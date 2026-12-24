import { expect, test } from 'vitest';
import { connectionHash, parse } from './route';

test('a hash names a screen, and nothing else does', () => {
  for (const name of ['overview', 'connections', 'assets', 'outputs', 'activity']) {
    expect(parse(`#${name}`)).toEqual({ name });
  }
  const unknown = ['', '#', '#x', '#connection', '#connection/', '#overview/a', '#constructor'];
  for (const hash of [...unknown, '#connection/%', '#connection/%E0%A4', '#connection/a/b']) {
    expect(parse(hash), hash).toBeNull();
  }
});

test('an id survives the way through the address', () => {
  for (const id of ['press-01', 'a/b', '50 %', '<img onerror=x>', 'ü', '#']) {
    expect(parse(connectionHash(id))).toEqual({ name: 'connection', id });
  }
});

test('a link to a connection can carry a search', () => {
  for (const search of ['spindle/speed', 'a&b=c', '50 %?', '#', 'ü']) {
    expect(parse(connectionHash('press-01', search))).toEqual({
      name: 'connection',
      id: 'press-01',
      search,
    });
  }
  expect(connectionHash('press-01', '')).toBe('#connection/press-01');
  expect(parse('#connection/a?q=')).toEqual({ name: 'connection', id: 'a' });
  for (const hash of ['#connection/?q=a', '#connection/a?q=%', '#connection/a?x=1', '#overview?q=a']) {
    expect(parse(hash), hash).toBeNull();
  }
});
