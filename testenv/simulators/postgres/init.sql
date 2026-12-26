-- Test data for heptgon-plugin-sql. Made-up values, test passwords only.
CREATE ROLE reader LOGIN PASSWORD 'reader-password';
-- May write: only the read only transaction stops it, which the tests prove.
CREATE ROLE careless LOGIN PASSWORD 'careless-password';

CREATE TABLE press (
  b boolean, i2 smallint, i4 integer, i8 bigint, f4 real, f8 double precision,
  t text, by bytea, ts timestamptz, j jsonb, n numeric, gone integer, nan double precision
);
INSERT INTO press VALUES (true, -2, 70000, 5000000000, 1.5, 2.25, 'auto', '\x0102',
  '2026-01-02 03:04:05+00', '{"a":1}', 12.5, NULL, 'NaN');
GRANT SELECT ON press TO reader;
GRANT SELECT, UPDATE ON press TO careless;

-- A change of the data is logged as testenv/check-no-writes.sh expects it.
CREATE FUNCTION log_write() RETURNS trigger LANGUAGE plpgsql AS
  $$ BEGIN RAISE LOG '{"WRITE": true, "op": "%"}', TG_OP; RETURN NULL; END $$;
CREATE TRIGGER writes AFTER INSERT OR UPDATE OR DELETE OR TRUNCATE ON press
  FOR EACH STATEMENT EXECUTE FUNCTION log_write();
