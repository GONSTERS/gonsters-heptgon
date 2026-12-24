//! The pages of the web UI. They hold no data, so they need no session.

use axum::Router;
use axum::http::header;
use axum::response::Html;
use axum::routing::get;

/// Path and content of a file.
type File = (&'static str, &'static [u8]);

/// What `web/dist` held at build time. Empty without a web build.
pub(crate) static FILES: &[File] = include!(concat!(env!("OUT_DIR"), "/assets.rs"));

const NOT_BUILT: &str = "<!doctype html>
<html lang=\"en\">
<meta charset=\"utf-8\">
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">
<title>Heptgon</title>
<h1>The web pages are not in this build</h1>
<p>heptgon-ui was compiled without them. Build them first, with Node.js 26, then the service again:</p>
<pre>cd crates/heptgon-ui/web
npm ci --ignore-scripts
npm run build
cd ../../..
cargo build -p heptgon-ui --release</pre>
</html>
";

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension) {
        Some("css") => "text/css; charset=utf-8",
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("txt") => "text/plain; charset=utf-8",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// Adds the pages to `router`.
pub(crate) fn add<S: Clone + Send + Sync + 'static>(
    mut router: Router<S>,
    files: &[File],
) -> Router<S> {
    for &(path, content) in files {
        // Vite puts a hash of the content into the names of the files in there.
        let cache = if path.starts_with("/assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        let headers = [
            (header::CONTENT_TYPE, content_type(path)),
            (header::CACHE_CONTROL, cache),
        ];
        let page = get(move || async move { (headers, content) });
        if path == "/index.html" {
            router = router.route("/", page.clone());
        }
        router = router.route(path, page);
    }
    if files.is_empty() {
        let page = get(async || ([(header::CACHE_CONTROL, "no-cache")], Html(NOT_BUILT)));
        router = router.route("/", page);
    }
    router
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../build.rs"]
mod build;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use axum::body::Body;
    use axum::http::{HeaderMap, Request};
    use hyper::service::Service as _;
    use hyper_util::service::TowerToHyperService;

    use super::*;

    const BUILT: &[File] = &[
        ("/assets/index-BcXVPD7q.css", b"css"),
        ("/assets/index-BcXVPD7q.js", b"js"),
        ("/assets/next-BcXVPD7q.woff2", b"\xff\0"),
        ("/index.html", b"<!doctype html>"),
        ("/licenses/font.txt", b"OFL"),
        ("/mark.svg", b"<svg/>"),
    ];

    async fn ask(files: &[File], method: &str, path: &str) -> (u16, HeaderMap, Vec<u8>) {
        let app = TowerToHyperService::new(add(Router::new(), files));
        let request = Request::builder().method(method).uri(path);
        let response = app
            .call(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let (parts, body) = response.into_parts();
        let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        (parts.status.as_u16(), parts.headers, body.to_vec())
    }

    #[tokio::test]
    async fn without_a_web_build_the_page_says_how_to_build_it() {
        let (status, headers, body) = ask(&[], "GET", "/").await;
        assert_eq!(status, 200);
        assert_eq!(headers["content-type"], "text/html; charset=utf-8");
        assert_eq!(headers["cache-control"], "no-cache");
        let body = String::from_utf8(body).unwrap();
        for part in [
            "npm ci --ignore-scripts",
            "npm run build",
            "cargo build -p heptgon-ui",
        ] {
            assert!(body.contains(part), "{part}");
        }
        // The content security policy allows neither.
        assert!(!body.contains("style") && !body.contains("<script"));
    }

    #[tokio::test]
    async fn built_files_have_their_type_and_only_hashed_ones_are_kept() {
        const KEPT: &str = "public, max-age=31536000, immutable";
        for (path, kind, cache) in [
            ("/", "text/html; charset=utf-8", "no-cache"),
            ("/index.html", "text/html; charset=utf-8", "no-cache"),
            (
                "/licenses/font.txt",
                "text/plain; charset=utf-8",
                "no-cache",
            ),
            ("/mark.svg", "image/svg+xml", "no-cache"),
            (
                "/assets/index-BcXVPD7q.css",
                "text/css; charset=utf-8",
                KEPT,
            ),
            (
                "/assets/index-BcXVPD7q.js",
                "text/javascript; charset=utf-8",
                KEPT,
            ),
            ("/assets/next-BcXVPD7q.woff2", "font/woff2", KEPT),
        ] {
            let (status, headers, body) = ask(BUILT, "GET", path).await;
            assert_eq!(status, 200, "{path}");
            assert_eq!(headers["content-type"], kind, "{path}");
            assert_eq!(headers["cache-control"], cache, "{path}");
            let file = if path == "/" { "/index.html" } else { path };
            assert_eq!(body, BUILT.iter().find(|f| f.0 == file).unwrap().1);

            let (status, head, body) = ask(BUILT, "HEAD", path).await;
            assert_eq!((status, body.len()), (200, 0), "{path}");
            assert_eq!(head, headers, "{path}");
        }
    }

    #[tokio::test]
    async fn an_unknown_path_is_not_the_index_page() {
        for path in [
            "/overview",
            "/assets",
            "/assets/",
            "/assets/old.js",
            "//index.html",
        ] {
            assert_eq!(ask(BUILT, "GET", path).await.0, 404, "{path}");
        }
    }

    #[test]
    fn the_build_lists_every_file_or_none() {
        let dir = tempfile::tempdir().unwrap();
        let dist = dir.path().join("dist");
        assert_eq!(build::generate(&dist, false).unwrap(), "&[]");
        // Left by a web build that broke off.
        std::fs::create_dir_all(dist.join("assets")).unwrap();
        std::fs::write(dist.join("assets/a-1.js"), "").unwrap();
        assert_eq!(build::generate(&dist, false).unwrap(), "&[]");
        let error = build::generate(&dist, true).unwrap_err().to_string();
        assert!(
            error.contains("index.html") && error.contains("npm run build"),
            "{error}"
        );

        std::fs::write(dist.join("index.html"), "").unwrap();
        let list = build::generate(&dist, true).unwrap();
        assert_eq!(list.matches("include_bytes!").count(), 2, "{list}");
        let (assets, index) = (
            list.find("(\"/assets/a-1.js\""),
            list.find("(\"/index.html\""),
        );
        assert!(assets.is_some() && assets < index, "{list}");
    }
}
