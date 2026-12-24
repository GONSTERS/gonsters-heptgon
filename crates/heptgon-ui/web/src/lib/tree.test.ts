import { expect, test } from 'vitest';
import { tree, type Branch } from './tree';
import type { Config } from './types';

const point = (path: string) => ({ path, topic: `t/${path}` });
const config: Config = {
  sinks: [],
  connections: [
    { id: 'b', connector: 's7', asset: 'line2/oven', points: [point('t1')] },
    { id: 'a', connector: 'sim', asset: 'line1/press', points: [point('x/1'), point('x/2')] },
    { id: 'c', connector: 'sim', asset: 'line2/oven', points: [point('t2')] },
    { id: 'd', connector: 'sim', asset: 'line2/constructor', points: [] },
  ],
};
const short = (b: Branch): unknown => [b.key, b.total, b.branches.map(short), b.points.map((p) => `${p.connection} ${p.path}`)];

test('the levels of the hierarchy in the order of the config, with the points of all connections', () => {
  expect(tree(config).map(short)).toEqual([
    [
      'line2',
      2,
      [
        ['line2/oven', 2, [], ['b t1', 'c t2']],
        ['line2/constructor', 0, [], []],
      ],
      [],
    ],
    ['line1', 2, [['line1/press', 2, [], ['a x/1', 'a x/2']]], []],
  ]);
  expect(tree(config)[0]!.branches[1]!.name).toBe('constructor');
});
