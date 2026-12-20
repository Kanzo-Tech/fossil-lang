/**
 * `write` across the wasm boundary. The rules are `fossil-ide`'s (`tests/model.rs`); this holds
 * that a `Model` reaches them in its wire shape, and that what comes back is a program the checker
 * opens.
 */
import { describe, it, expect, beforeAll } from 'vitest';
import { fileURLToPath } from 'node:url';
import { readFile } from 'node:fs/promises';
import type { Model } from '@fossil-lang/types';
import { initFossilWasm, open, write } from '../src/index.js';
import { recordingHost } from './host.js';

beforeAll(async () => {
  await initFossilWasm(await readFile(fileURLToPath(new URL('../pkg/fossil_wasm_bg.wasm', import.meta.url))));
});

const MODEL: Model = {
  sources: [
    { name: 'laureates', format: 'csv', reference: 'laureates.csv' },
    { name: 'institutions', format: 'csv', reference: 'institutions.csv' },
    { name: 'affiliations', format: 'csv', reference: 'affiliations.csv', option: '|' },
  ],
  types: [
    {
      name: 'Laureates',
      source: 'laureates',
      identity: [{ name: 'id', column: 'id', primitive: 'int' }],
      fields: [
        { name: 'name', column: 'name', primitive: 'text' },
        { name: 'born', column: 'born', primitive: 'date', optional: true },
      ],
    },
    {
      name: 'Institutions',
      source: 'institutions',
      identity: [{ name: 'id', column: 'id', primitive: 'text' }],
      fields: [{ name: 'title', column: 'title', primitive: 'text' }],
    },
  ],
  edges: [
    { name: 'affiliation', from: 'Laureates', to: 'Institutions', on: 'affiliations', column: 'institution', join: 'laureate', many: true },
  ],
};

describe('write', () => {
  it('imports the model types from its document and maps them, the link file joined', async () => {
    const { program, shapes } = await write(MODEL, { base: 'https://acme.example', document: 'model.shexj' });
    expect(program).toContain('type { Laureates, Institutions } := io.shex("model.shexj")\n');
    expect(program).toContain('Laureates(id: Int) := "https://acme.example/id/laureates/{id}"\n');
    // ShExJ, as rudof serialises it: the link is a reference to the other shape, zero or more.
    expect(JSON.parse(shapes)).toMatchObject({ type: 'Schema' });
    expect(shapes.replace(/\s+/g, '')).toContain(
      '"predicate":"https://acme.example/vocab/affiliation","valueExpr":"https://acme.example/vocab/Institutions","min":0,"max":-1',
    );
    expect(program).toContain('affiliations := io.csv("affiliations.csv", delimiter = "|")\n');
    expect(program).toContain(
      'LaureatesAffiliation : Laureates(laureates.id) from laureates.join(affiliations, on = laureates.id == affiliations.laureate)\n',
    );
  });

  it('is a program the checker parses', async () => {
    const { program: text } = await write(MODEL, { base: 'https://acme.example', document: 'model.shexj' });
    const { host } = recordingHost('{}');
    const program = await open('written.fossil', { host, text });
    try {
      const syntax = (await program.diagnostics()).filter((d) => d.code.startsWith('syntax/'));
      expect(syntax).toEqual([]);
    } finally {
      program.close();
    }
  });
});
