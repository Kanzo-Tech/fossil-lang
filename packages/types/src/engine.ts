/**
 * The page's one SQL engine, as fossil needs it — a DuckDB-WASM with `httpfs` loaded and a file
 * registry.
 *
 * Fossil does not own it and does not boot one: `@kanzo-tech/mosaic`'s `engine()` is the reference
 * and satisfies this structurally. It is the database, not the reader: fossil puts a vended
 * credential into it as a scoped `CREATE SECRET` and names `s3://…` in SQL, so a credential never
 * reaches SQL text, an error message, a query-cache key or a view definition, and it rotates under
 * a view that stays. `registerFiles` and `dropFiles`, named for DuckDB-WASM's `registerFileURL` and
 * `dropFiles`, are for what a secret cannot reach — an Azure file, which
 * DuckDB-WASM has no extension for.
 */
export interface Engine {
  /**
   * Run one statement and answer in columns.
   *
   * **The signal reaches the running statement, not a queue.** A DuckDB-WASM connection runs one
   * statement at a time, so an abort that only dropped queued work would leave the one that matters
   * — the running, stale one — to finish. An engine interrupts it (`AsyncDuckDBConnection.send`
   * then `cancelSent()` in DuckDB-WASM, `interrupt()` on a native connection) and rejects with the
   * signal's reason, an `AbortError`; the connection answers the next statement as if the aborted
   * one had never been sent.
   *
   * **Columns, because a reader draws columns.** apache-arrow's `Table` is a {@link Table}
   * structurally, so a host hands back what DuckDB-WASM already produced and nothing turns columns
   * into objects and back.
   *
   * **fossil always passes one.** A statement fossil runs for a caller carries the caller's signal,
   * and one it runs for itself — a cleanup, a renewal — carries one that never aborts. TypeScript
   * accepts an implementation that declares fewer parameters, so an engine that ignores the signal
   * still compiles; it is the engine a Stop cannot reach.
   */
  query(sql: string, options: { readonly signal: AbortSignal }): Promise<Table>;
  /**
   * Make each URL readable under its name. The same URL again is a no-op and a new URL
   * replaces the lease behind the name — DuckDB-WASM's `registerFileURL` refuses a second URL
   * for a name, so this is the engine's to reconcile and never the caller's.
   */
  registerFiles(files: Record<string, string>): Promise<void>;
  /** Forget the names. A name the engine does not hold is ignored. */
  dropFiles(names: readonly string[]): Promise<void>;
}

/**
 * An answer, in columns — the part of apache-arrow's `Table` fossil reads, so an Arrow table is one
 * without a conversion and without this package depending on Arrow.
 */
export interface Table {
  readonly numRows: number;
  readonly schema: { readonly fields: readonly Field[] };
  /** One column by name, or `null` when the answer has none of that name. */
  getChild(name: string): Vector | null;
}

/** One column of an answer, the part of apache-arrow's `Field` fossil reads: its name and its type. */
export interface Field {
  readonly name: string;
  readonly nullable: boolean;
  readonly type: DataType;
}

/**
 * A column's type, the part of an Arrow decoder's `DataType` fossil reads. `typeId` numbers it as
 * Arrow's IPC schema does (`Schema.fbs`'s `Type`, `-1` for a dictionary), and each parameter has
 * the name the schema gives it; a type has only its own. It is how a profile types a source's
 * columns: by what the engine answers, never by a name the engine prints.
 *
 * **Two decoders, three names apart.** apache-arrow keeps the schema's names; flechette — what
 * `@kanzo-tech/mosaic`'s `engine()` decodes with, through mosaic-core's `decodeIPC` — names an
 * integer's sign `signed`, and a fixed-size binary's width and a fixed-size list's length both
 * `stride`. An engine answers in one or the other, so fossil reads both and sends the module the
 * schema's. A third decoder with names of its own is a third column here, not a conversion in the
 * host.
 */
export interface DataType {
  readonly typeId: number;
  readonly bitWidth?: number;
  /** An integer's sign, apache-arrow's name for it. */
  readonly isSigned?: boolean;
  /** An integer's sign, flechette's name for it. */
  readonly signed?: boolean;
  readonly precision?: number;
  readonly scale?: number;
  readonly unit?: number;
  readonly timezone?: string | null;
  /** A fixed-size binary's width in bytes, apache-arrow's name for it. */
  readonly byteWidth?: number;
  /** A fixed-size list's length, apache-arrow's name for it. */
  readonly listSize?: number;
  /** flechette's name for both: a fixed-size binary's width, a fixed-size list's length. */
  readonly stride?: number;
  readonly keysSorted?: boolean;
  readonly mode?: number;
  readonly typeIds?: ArrayLike<number>;
  readonly children?: readonly Field[];
  readonly dictionary?: DataType;
  readonly indices?: DataType;
}

/** One query's answer as the profiler takes it: the answer's fields, and every cell its text or `null`. */
export interface ProfileAnswer {
  readonly fields: readonly Field[];
  readonly rows: (string | null)[][];
}

/**
 * One column of a {@link Table}, the part of apache-arrow's `Vector` fossil reads. `get` answers
 * `null` for a null; `toArray` is the column's own array — a typed array for a fixed-width type, in which a null reads as that type's zero.
 */
export interface Vector {
  readonly length: number;
  get(index: number): unknown;
  toArray(): ArrayLike<unknown>;
}
