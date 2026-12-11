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

const SHAPE = 'PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n<http://example.org/Person> { <http://example.org/name> xsd:string }\n';

const PROGRAM = `type { Person } := io.shex("@vocab/person.shex")
`;

describe('FossilProgram.compile', () => {
  it('hands over the shape document the program names, as written, reading no source', async () => {
    const { host, fetched } = recordingHost(SHAPE);
    const program = await open('person.fossil', { host, text: PROGRAM });
    try {
      const { schema, vertices, edges, shapes } = await program.compile();
      // The document, and nothing else: no source was read.
      expect(fetched).toEqual(['http://minio.example/vocab/shapes/person.shex']);
      // A type imported and never written has no table: `vertices` is what is written.
      expect(schema).toEqual({ nodes: [], edges: [] });
      expect(vertices).toEqual([]);
      expect(edges).toEqual([]);
      expect(shapes.map((s) => [s.language, s.text])).toEqual([['shex', SHAPE]]);
    } finally {
      program.close();
    }
  });

  it('refuses a program with an error, its diagnostics riding the failure', async () => {
    const { host } = recordingHost(SHAPE);
    const program = await open('person.fossil', { host, text: `${PROGRAM}\nPeople : Person from Nobody\n` });
    try {
      await expect(program.compile()).rejects.toMatchObject({ code: 'run/does-not-compile' });
    } finally {
      program.close();
    }
  });
});
