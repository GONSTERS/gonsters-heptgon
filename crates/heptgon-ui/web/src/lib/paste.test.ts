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
