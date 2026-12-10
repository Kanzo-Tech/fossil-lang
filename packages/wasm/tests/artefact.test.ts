/**
 * `program.artefact()` is the program handed over — a DuckDB query a vertex type over its triples and its shape
 * documents — across the real wasm boundary. What the query means is `fossil-sql`'s, held to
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
    @iri("https://schema.org/name") name: String
`;

describe('FossilProgram.artefact', () => {
  it('hands the declared types over in ShEx and SHACL, reading no source', async () => {
    const { host, fetched } = recordingHost('{}');
    const program = await open('declared.fossil', { host, text: PROGRAM });
    try {
      const { types, shapes } = await program.artefact();
      expect(fetched).toEqual([]);
      // A type declared and never written has no triples, so no query: `types` is what is written.
      expect(types).toEqual([]);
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
      await expect(program.artefact()).rejects.toMatchObject({ code: 'run/does-not-compile' });
    } finally {
      program.close();
    }
  });
});
