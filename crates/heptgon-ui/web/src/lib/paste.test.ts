import { expect, test } from 'vitest';
import { asCsv } from './paste';

test('cells with tabs become CSV, with quotes and commas kept', () => {
  expect(asCsv('path\taddress\ttype\tdescription\r\na\tDB1,INT0\tint16\t12" pipe, "new"\r\n')).toBe(
    'path,address,type,description\na,"DB1,INT0",int16,"12"" pipe, ""new"""\n',
  );
});

test('a cell that the spreadsheet quoted keeps its line break and tab, and lines stay in place', () => {
  expect(asCsv('path\tdescription\tunit\na\t"two\nlines ""x""\tand"\t\n\nb\t"x"\tm')).toBe(
    'path,description,unit\na,"two\nlines ""x""\tand",\n\nb,"""x""",m\n',
  );
});

test('text without tabs is taken as CSV already', () => {
  expect(asCsv('path,address,type\na,"b,c",bool\n')).toBe('path,address,type\na,"b,c",bool\n');
});

test('a lone quote does not swallow the rows up to the next one', () => {
  const rows = ['path\taddress\ttype\tdescription', 'a\t1\tbool\t"', 'b\t2\tbool\tx', 'c\t3\tbool\t"', 'd\t4\tbool\ty'];
  expect(asCsv(rows.join('\n'))).toBe(
    'path,address,type,description\na,1,bool,""""\nb,2,bool,x\nc,3,bool,""""\nd,4,bool,y\n',
  );
  // In a middle column, where no line between the two quotes is a whole row.
  expect(asCsv('path\tdescription\taddress\na\t"b\t1\nc\tb"\t2')).toBe('path,description,address\na,"""b",1\nc,"b""",2\n');
});

test('an unclosed quote takes no noticeable time', () => {
  const started = performance.now();
  asCsv(`path\taddress\ttype\n"${'x\n'.repeat(80_000)}`);
  expect(performance.now() - started).toBeLessThan(1000);
});

test('a quote that opens in a later column and closes in an earlier one gives a row with cells to spare', () => {
  // The check of the CSV refuses such a row, so nothing is merged unseen.
  expect(asCsv('path\taddress\tdescription\na\t1\t"b\nc"\t2\td')).toBe('path,address,description\na,1,"b\nc",2,d\n');
});
