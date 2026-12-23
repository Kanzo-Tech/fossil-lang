/**
 * The program a {@link Schema} implies — W3C's Direct Mapping of its tables' keys and references —
 * written as Fossil in one canonical layout and the ShEx document it imports its types from, every
 * IRI under the workspace's base, with the tables it left out. The rules are `fossil_ide::model`'s;
 * the program is checked like any other.
 */
import { write as raw } from '../pkg/fossil_wasm.js';
import type { Schema, Written } from '@fossil-lang/types';
import { until } from '@fossil-lang/types/internal';

import { initFossilWasm } from './load.js';

/**
 * The program `schema` implies, every IRI under `base` (`https://acme.example/` makes
 * `https://acme.example/vocab/Laureates`), and the ShExJ document it imports its types from, which
 * the program names `document` — stored there, or held by the host and handed to `open` as
 * `documents[document]`: each type imported, each source bound,
 * one mapping per type and one more per relation read across a link file. The same schema writes
 * the same text. Boots the module itself; `signal` stops the wait for the boot.
 */
export async function write(
  schema: Schema,
  { base, document, signal }: { base: string; document: string; signal?: AbortSignal },
): Promise<Written> {
  await until(initFossilWasm(), signal);
  return raw(schema, base, document);
}
