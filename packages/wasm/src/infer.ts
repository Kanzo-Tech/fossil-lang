/**
 * The {@link Schema} a {@link Profile} implies, in W3C CSVW's words — each column's datatype, each
 * table's primary key, the table each column references — every facet `declared` names taken as
 * declared and every other inferred, as DuckDB's `sniff_csv` answers the `read_csv` call one would
 * write and the options one passes win. Keys and references are scored by HoPF (Jiang and Naumann,
 * 2020); each choice between candidates is a {@link Decision} with the features it rests on, and
 * those not `settled` are the ones to show a person. The rules are `fossil_ide::model::infer`'s;
 * {@link write} makes the schema a program.
 */
import { infer as raw } from '../pkg/fossil_wasm.js';
import type { Inferred, Profile, Schema } from '@fossil-lang/types';
import { until } from '@fossil-lang/types/internal';

import { initFossilWasm } from './load.js';

/**
 * The schema `profile` implies. A facet `declared` names — a table's `primaryKey`, a column's
 * `datatype`, `references` (`null` for none) or `suppressOutput` — is taken as it is; a person's
 * answer to a decision is declared so. Boots the module itself; `signal` stops the wait for the
 * boot.
 */
export async function infer(
  profile: Profile,
  { declared = { tables: [] }, signal }: { declared?: Schema; signal?: AbortSignal } = {},
): Promise<Inferred> {
  await until(initFossilWasm(), signal);
  return raw(profile, declared);
}
