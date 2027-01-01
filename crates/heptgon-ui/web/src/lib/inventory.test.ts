import { describe, expect, it } from 'vitest';
import { csv } from './inventory';

describe('inventory csv', () => {
  it('keeps a device from writing a formula', () => {
    expect(csv([{ connection: 'plc1', model: '=1+1', name: 'a,"b"' }, { connection: 'sim', note: 'not_supported' }])).toBe(
      'connection,vendor,model,firmware,serial,name,note\nplc1,,\'=1+1,,,"a,""b""",\nsim,,,,,,not_supported\n',
    );
  });
});
