//! Sends one mail (NFR-06): just enough of SMTP for a notification, over the TLS that the daemon
//! uses elsewhere. Nothing is sent before the connection is protected, unless the server is on
//! this host.

use std::path::Path;

use base64::Engine as _;
use heptgon_config::model::{EmailSettings, SmtpSecurity};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;

/// Longest answer line and most lines of one answer.
const MAX_LINE: usize = 1000;
const MAX_LINES: usize = 64;

struct Session<S: AsyncRead + AsyncWrite + Unpin>(BufReader<S>);

impl<S: AsyncRead + AsyncWrite + Unpin> Session<S> {
    fn new(stream: S) -> Self {
        Self(BufReader::new(stream))
    }

    /// Reads one answer and checks that its code starts with `class`. The text of the server is
    /// not put into the error: it can repeat what was sent.
    async fn answer(&mut self, class: u8, after: &str) -> Result<(), String> {
        for _ in 0..MAX_LINES {
            let mut line = Vec::new();
            loop {
                let chunk = self.0.fill_buf().await.map_err(|e| e.to_string())?;
                if chunk.is_empty() {
                    return Err(format!(
                        "the mail server closed the connection after {after}"
                    ));
                }
                let end = chunk.iter().position(|b| *b == b'\n');
                let take = end.map_or(chunk.len(), |i| i + 1);
                line.extend_from_slice(&chunk[..take]);
                self.0.consume(take);
                if line.len() > MAX_LINE {
                    return Err("the mail server sent a line that is too long".to_owned());
                }
                if end.is_some() {
                    break;
                }
            }
            // `250-more` goes on, `250 last` ends the answer.
            if line.get(3) != Some(&b'-') {
                return if line.first() == Some(&class) {
                    Ok(())
                } else {
                    let code = String::from_utf8_lossy(&line[..line.len().min(3)]).into_owned();
                    Err(format!("the mail server answered {code} to {after}"))
                };
            }
        }
        Err("the mail server sent an answer with too many lines".to_owned())
    }

    async fn say(&mut self, line: &str, class: u8, what: &str) -> Result<(), String> {
        self.0
            .write_all(format!("{line}\r\n").as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        self.0.flush().await.map_err(|e| e.to_string())?;
        self.answer(class, what).await
    }

    /// Everything after the greeting.
    async fn deliver(
        mut self,
        to: &EmailSettings,
        subject: &str,
        text: &str,
    ) -> Result<(), String> {
        self.say("EHLO heptgon", b'2', "EHLO").await?;
        if let Some((user, password)) = &to.login {
            let password = password.resolve().map_err(|e| e.to_string())?;
            let plain = format!("\0{user}\0{}", password.expose());
            let plain = base64::engine::general_purpose::STANDARD.encode(plain);
            self.say(&format!("AUTH PLAIN {plain}"), b'2', "AUTH")
                .await?;
        }
        self.say(&format!("MAIL FROM:<{}>", to.from), b'2', "MAIL")
            .await?;
        for receiver in &to.to {
            self.say(&format!("RCPT TO:<{receiver}>"), b'2', "RCPT")
                .await?;
        }
        self.say("DATA", b'3', "DATA").await?;
        let mail = mail(to, subject, text);
        self.say(&format!("{mail}\r\n."), b'2', "the mail").await?;
        // The mail is taken; how the server says goodbye does not matter.
        let _ = self.say("QUIT", b'2', "QUIT").await;
        Ok(())
    }
}

/// Headers and body. A line that starts with a dot gets one more, so that it does not end the mail.
fn mail(to: &EmailSettings, subject: &str, text: &str) -> String {
    let one_line = |s: &str| s.replace(['\r', '\n'], " ");
    let mut out = format!(
        "From: <{}>\r\nTo: <{}>\r\nSubject: {}\r\nContent-Type: text/plain; charset=utf-8\r\nAuto-Submitted: auto-generated\r\n",
        to.from,
        to.to.join(">, <"),
        one_line(subject)
    );
    for line in text.lines() {
        out.push_str("\r\n");
        if line.starts_with('.') {
            out.push('.');
        }
        out.push_str(line);
    }
    out
}

/// Sends `text` to every receiver.
pub(crate) async fn send(
    to: &EmailSettings,
    ca_file: Option<&Path>,
    subject: &str,
    text: &str,
) -> Result<(), String> {
    let stream = TcpStream::connect((to.host.as_str(), to.port))
        .await
        .map_err(|e| e.to_string())?;
    match to.security {
        SmtpSecurity::Plain => {
            let mut session = Session::new(stream);
            session.answer(b'2', "connecting").await?;
            session.deliver(to, subject, text).await
        }
        SmtpSecurity::Tls => {
            let stream = crate::problems::tls(ca_file, &to.host, stream).await?;
            let mut session = Session::new(stream);
            session.answer(b'2', "connecting").await?;
            session.deliver(to, subject, text).await
        }
        SmtpSecurity::StartTls => {
            let mut session = Session::new(stream);
            session.answer(b'2', "connecting").await?;
            session.say("EHLO heptgon", b'2', "EHLO").await?;
            session.say("STARTTLS", b'2', "STARTTLS").await?;
            // Bytes that came with the answer were not protected: someone may have added them.
            if !session.0.buffer().is_empty() {
                return Err("the mail server sent more than its answer to STARTTLS".to_owned());
            }
            let stream = crate::problems::tls(ca_file, &to.host, session.0.into_inner()).await?;
            // No greeting follows on the protected connection.
            Session::new(stream).deliver(to, subject, text).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt as _;

    fn settings(port: u16, security: SmtpSecurity) -> EmailSettings {
        EmailSettings {
            host: "127.0.0.1".to_owned(),
            port,
            security,
            login: None,
            from: "gw@example.com".to_owned(),
            to: vec!["a@example.com".to_owned(), "b@example.com".to_owned()],
        }
    }

    /// Answers each command with the next of `answers` and returns what it was told.
    async fn server(answers: &'static [&'static str]) -> (u16, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut seen = Vec::new();
            for answer in answers {
                stream
                    .write_all(format!("{answer}\r\n").as_bytes())
                    .await
                    .unwrap();
                // The client waits for each answer, so one read is one command.
                let mut buffer = vec![0; 4096];
                let n = stream.read(&mut buffer).await.unwrap_or(0);
                seen.extend_from_slice(&buffer[..n]);
            }
            String::from_utf8_lossy(&seen).into_owned()
        });
        (port, task)
    }

    #[tokio::test]
    async fn a_mail_goes_to_every_receiver_and_a_dot_does_not_end_it() {
        let (port, task) = server(&[
            "220 hello",
            "250-mail\r\n250 ok",
            "250 ok",
            "250 ok",
            "250 ok",
            "354 go",
            "250 taken",
            "221 bye",
        ])
        .await;
        let to = settings(port, SmtpSecurity::Plain);
        send(&to, None, "down\r\nBcc: x@evil", "one\n.\ntwo")
            .await
            .unwrap();
        let seen = task.await.unwrap();
        for part in [
            "EHLO heptgon\r\nMAIL FROM:<gw@example.com>\r\n",
            "RCPT TO:<a@example.com>\r\nRCPT TO:<b@example.com>\r\nDATA\r\n",
            "Subject: down  Bcc: x@evil\r\n",
            "\r\n\r\none\r\n..\r\ntwo\r\n.\r\n",
        ] {
            assert!(seen.contains(part), "{part:?} not in {seen:?}");
        }
    }

    #[tokio::test]
    async fn a_refusal_is_an_error_with_the_code_only() {
        let (port, _task) = server(&["220 hello", "250 ok", "550 no such secret-user"]).await;
        let to = settings(port, SmtpSecurity::Plain);
        let e = send(&to, None, "s", "t").await.unwrap_err();
        assert_eq!(e, "the mail server answered 550 to MAIL");
    }

    #[tokio::test]
    async fn nothing_but_starttls_is_sent_to_a_server_that_refuses_it() {
        let (port, task) = server(&["220 hello", "250 ok", "454 no TLS"]).await;
        let to = settings(port, SmtpSecurity::StartTls);
        assert!(send(&to, None, "s", "t").await.is_err());
        assert_eq!(task.await.unwrap(), "EHLO heptgon\r\nSTARTTLS\r\n");
    }

    /// Against a real mail server that the person running it started, all over one of the three
    /// kinds of connection: `HEPTGON_SMTP_TEST="plain|tls|starttls host port [ca.pem]"`. The server
    /// must accept any user; the password is `PATH`, which is always set.
    #[tokio::test]
    #[ignore = "needs a mail server: set HEPTGON_SMTP_TEST"]
    async fn a_real_server_takes_the_mail() {
        let wanted = std::env::var("HEPTGON_SMTP_TEST").unwrap();
        let mut wanted = wanted.split_whitespace();
        let security = match wanted.next().unwrap() {
            "plain" => SmtpSecurity::Plain,
            "tls" => SmtpSecurity::Tls,
            "starttls" => SmtpSecurity::StartTls,
            other => panic!("{other}"),
        };
        let host = wanted.next().unwrap().to_owned();
        let port = wanted.next().unwrap().parse().unwrap();
        let ca = wanted.next().map(std::path::PathBuf::from);
        let login = ca.as_ref().map(|_| {
            let password = heptgon_config::secret::SecretRef::Env("PATH".to_owned());
            ("gateway".to_owned(), password)
        });
        let to = EmailSettings {
            host,
            login,
            ..settings(port, security)
        };
        send(&to, ca.as_deref(), "Heptgon test", "one\n.\ntwo")
            .await
            .unwrap();
    }
}
