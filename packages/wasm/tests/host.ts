import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';

import { initFossilStorage } from '@fossil-lang/storage';
import type { DataType, Engine, Host, Scope, Table } from '@fossil-lang/types';
import { vi } from 'vitest';

await initFossilStorage(
  await readFile(createRequire(import.meta.url).resolve('@fossil-lang/storage/pkg/fossil_storage_wasm_bg.wasm')),
);

export const CONNECTIONS = { vocab: 's3://vocab/shapes', lake: 's3://lake' };

/**
 * A host that vends a read credential on each connection's prefix, and a `fetch` that answers the
 * GET of `person.shex` with `shape` as S3 does — recording every scope asked and every URL fetched.
 */
export function recordingHost(shape: string) {
  const asked: Scope[] = [];
  const fetched: string[] = [];
  const host: Host = {
    connections: async () => CONNECTIONS,
    credentials: async (scope) => {
      asked.push(scope);
      if (!('connection' in scope)) return [];
      const prefix = `${CONNECTIONS[scope.connection as keyof typeof CONNECTIONS]}/`;
      return [
        {
          prefix,
          config: {
            's3.access-key-id': 'K',
            's3.secret-access-key': 'secret',
            's3.endpoint': 'http://minio.example',
            's3.path-style-access': 'true',
            'client.region': 'us-east-1',
          },
        },
      ];
    },
  };
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const { url } = new Request(input, init);
      fetched.push(url);
      const response =
        new URL(url).pathname === '/vocab/shapes/person.shex'
          ? new Response(shape, {
              headers: {
                'content-length': String(new TextEncoder().encode(shape).length),
                'last-modified': 'Tue, 29 Sep 2026 08:00:00 GMT',
                etag: '"e"',
              },
            })
          : new Response('', { status: 404 });
      // A fetched response carries its URL, and a client reads it back.
      return Object.defineProperty(response, 'url', { value: url });
    }),
  );
  return { host, asked, fetched };
}

/** Rows as the columns an engine answers in. */
export function tableOf(rows: readonly Record<string, unknown>[]): Table {
  const names = [...new Set(rows.flatMap((row) => Object.keys(row)))];
  return {
    numRows: rows.length,
    schema: { fields: names.map((name) => ({ name, nullable: true, type: ARROW.utf8 })) },
    getChild: (name) =>
      names.includes(name)
        ? {
            length: rows.length,
            get: (i) => rows[i]?.[name] ?? null,
            toArray: () => rows.map((row) => row[name]),
          }
        : null,
  };
}

/** Arrow's types as apache-arrow numbers them (`Schema.fbs`): what a test engine answers a column with. */
export const ARROW = {
  int32: { typeId: 2, bitWidth: 32, isSigned: true },
  int64: { typeId: 2, bitWidth: 64, isSigned: true },
  float64: { typeId: 3, precision: 2 },
  utf8: { typeId: 5 },
  timestamp: { typeId: 10, unit: 2, timezone: null },
} satisfies Record<string, DataType>;

/** The same types as flechette numbers them — what `@kanzo-tech/mosaic`'s engine answers with:
 *  an integer's sign is `signed`, not `isSigned`. */
export const FLECHETTE = {
  int64: { typeId: 2, bitWidth: 64, signed: true },
  uint8: { typeId: 2, bitWidth: 8, signed: false },
} satisfies Record<string, DataType>;

/** Whether `sql` asks a source's columns: the profiler's query whose answer is its fields and no row. */
export const asksColumns = (sql: string) => sql.endsWith(' LIMIT 0');

/** Whether `sql` asks which of a source's columns have an empty cell: one `count(*) > count(c)` a column. */
export const asksEmpties = (sql: string) => sql.includes('count(*) > count(');

/** The answer to [`asksEmpties`]: one row saying no column has an empty cell. */
export function noEmpties(sql: string): Table {
  const n = sql.split('count(*) > count(').length - 1;
  return tableOf([Object.fromEntries(Array.from({ length: n }, (_, i) => [`c${i}`, 'false']))]);
}

/** The answer of no row whose fields are `columns`: what an engine says a source's columns are. */
export function columnsOf(columns: Readonly<Record<string, DataType>>): Table {
  return {
    numRows: 0,
    schema: { fields: Object.entries(columns).map(([name, type]) => ({ name, nullable: true, type })) },
    getChild: () => null,
  };
}

/** An engine that answers a source's columns with `columns`, or throws `failure` when asked them. */
export function describingEngine(columns: Readonly<Record<string, DataType>>, failure?: Error): Engine {
  return {
    query: async (sql) => {
      if (sql.includes('duckdb_extensions()')) return tableOf([{ loaded: true }]);
      if (asksEmpties(sql)) return noEmpties(sql);
      if (!asksColumns(sql)) return tableOf([]);
      if (failure !== undefined) throw failure;
      return columnsOf(columns);
    },
    registerFiles: async () => {},
    dropFiles: async () => {},
  };
}
