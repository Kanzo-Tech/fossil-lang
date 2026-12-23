/**
 * `infer` and `write` across the wasm boundary. The rules are `fossil-ide`'s (`tests/model.rs`, and
 * `fossil-sql`'s `tests/written.rs` over real files); this holds that a `Profile` and a declared
 * `Schema` reach them in their wire shape, and that the schema and its program come back in theirs.
 */
import { describe, it, expect, beforeAll } from 'vitest';
import { fileURLToPath } from 'node:url';
import { readFile } from 'node:fs/promises';
import type { Inclusion, Profile, SourceProfile } from '@fossil-lang/types';
import { infer, initFossilWasm, write } from '../src/index.js';

beforeAll(async () => {
  await initFossilWasm(await readFile(fileURLToPath(new URL('../pkg/fossil_wasm_bg.wasm', import.meta.url))));
});

function source(binding: string, columns: string[], keys: string[], option?: string): SourceProfile {
  return {
    binding,
    format: 'csv',
    option,
    descriptor: { key: `${binding}.csv`, columns: columns.map((name) => ({ name, primitive: 'text', optional: false })), etag: '' },
    rows: 3,
    sampled: false,
    columns: columns.map((name) => ({ name, null_count: 0, distinct_count: 3 })),
    candidate_keys: keys,
    sample: [],
  };
}

/** `from` holds every one of the three values of `to`, one in each of the key's first three shares. */
function inclusion(from: [string, string], to: [string, string]): Inclusion {
  return {
    from: { source: from[0], column: from[1] },
    to: { source: to[0], column: to[1] },
    values: 3,
    referenced: 3,
    span: 3,
    histogram: [1, 1, 1, ...Array<number>(17).fill(0)],
  };
}

const PROFILE: Profile = {
  sources: [
    source('laureates', ['id', 'name'], ['id']),
    source('institutions', ['id', 'city'], ['id']),
    source('affiliations', ['laureate_id', 'institution_id'], [], '|'),
  ],
  inclusions: [
    inclusion(['affiliations', 'laureate_id'], ['laureates', 'id']),
    inclusion(['affiliations', 'institution_id'], ['institutions', 'id']),
  ],
  failed: [],
};

describe('infer', () => {
  it('reads a link file of two columns as a relation, each end a settled reference', async () => {
    const { schema, decisions } = await infer(PROFILE);
    const affiliations = schema.tables.find((t) => t.source === 'affiliations');
    expect(affiliations?.primaryKey).toEqual([]);
    expect(affiliations?.option).toBe('|');
    expect((affiliations?.columns ?? []).map((c) => c.references)).toEqual(['laureates', 'institutions']);
    const ends = decisions.filter((d) => d.table === 'affiliations' && d.facet === 'references');
    expect(ends.map((d) => [d.column, d.settled, d.candidates[0]?.value])).toEqual([
      ['laureate_id', true, ['laureates']],
      ['institution_id', true, ['institutions']],
    ]);
    const { program, left_out: leftOut } = await write(schema, { base: 'https://acme.example/', document: 'n.shexj' });
    expect(program).toContain('from laureates.join(affiliations, on = laureates.id == affiliations.laureate_id)');
    expect(leftOut ?? []).toEqual([]);
  });

  it('takes a declared facet as declared', async () => {
    const declared = { tables: [{ source: 'affiliations', primaryKey: ['laureate_id', 'institution_id'] }] };
    const { schema, decisions } = await infer(PROFILE, { declared });
    expect(schema.tables.find((t) => t.source === 'affiliations')?.primaryKey).toEqual(['laureate_id', 'institution_id']);
    expect(decisions.some((d) => d.table === 'affiliations' && d.facet === 'primaryKey')).toBe(false);
    const { program } = await write(schema, { base: 'https://acme.example/', document: 'n.shexj' });
    expect(program).toContain('Affiliations(laureate_id: Text, institution_id: Text)');
  });
});
