-- Turns TLS on with the certificate of testenv/compose/gen-certs.sh (test server only). SQL and
-- not a script: a script from a mounted directory does not run on every Docker host.
COPY (SELECT 1) TO PROGRAM 'cp /certs/server.crt /certs/server.key "$PGDATA"/ && chmod 600 "$PGDATA"/server.key';
ALTER SYSTEM SET ssl = on;
