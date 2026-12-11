/**
 * `program.compile()` is the program handed over — its plan: the graph's schema, a DuckDB query a table, and its
 * shape documents — across the real wasm boundary. What the queries mean is `fossil-sql`'s, held to
 * the standards' test suites by `crates/fossil-sql/tests/conformance.rs`; this holds that the export reaches JS with the
 * wire shape `@fossil-lang/types` declares, and refuses a program with an error.
 */
import { describe, it, expect, beforeAll } from 'vitest';
import { fileURLToPath } from 'node:url';
import { readFile } from 'node:fs/promises';
import { initFossilWasm, open } from '../src/index.js';
import { recordingHost } from './host.js';

beforeAll(async () => {
  await initFossilWasm(await readFile(fileURLToPath(new URL('../pkg/fossil_wasm_bg.wasm', import.meta.url))));
});

const PROGRAM = `@iri("https://schema.org/Person")
type Laureate
    @iri("https://schema.org/name") name: Text
`;

describe('FossilProgram.compile', () => {
  it('hands the declared types over in ShEx and SHACL, reading no source', async () => {
    const { host, fetched } = recordingHost('{}');
    const program = await open('declared.fossil', { host, text: PROGRAM });
    try {
      const { schema, vertices, edges, shapes } = await program.compile();
      expect(fetched).toEqual([]);
      // A type declared and never written has no table: `vertices` is what is written.
      expect(schema).toEqual({ nodes: [], edges: [] });
      expect(vertices).toEqual([]);
      expect(edges).toEqual([]);
      expect(shapes.filter((s) => s.generated).map((s) => [s.language, s.location])).toEqual([
        ['shex', 'declared.shex'],
        ['shacl', 'declared.shacl.ttl'],
      ]);
      expect(shapes.find((s) => s.language === 'shacl')?.text).toContain('https://schema.org/name');
    } finally {
      program.close();
    }
  });

  it('refuses a program with an error, its diagnostics riding the failure', async () => {
    const { host } = recordingHost('{}');
    const program = await open('declared.fossil', { host, text: `${PROGRAM}\nPeople : Laureate from Nobody\n` });
    try {
      await expect(program.compile()).rejects.toMatchObject({ code: 'run/does-not-compile' });
    } finally {
      program.close();
    }
  });
});
