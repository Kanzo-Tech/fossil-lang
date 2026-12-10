import type { Host, Scope } from '@fossil-lang/types';
import { until } from '@fossil-lang/types/internal';

import { initFossilStorage, storageWriter } from './wasm.js';

/** A scope made writable through `object_store`, from the credentials the host vends `write` on. */
export interface Writer {
  /** The prefixes the host vended for the scope: a location is written under one of them. */
  readonly prefixes: readonly string[];
  /**
   * Put `bytes` at `location`, whole: resolves once the store has them. `signal` abandons the
   * wait, rejecting with its reason; a request already sent is not withdrawn.
   *
   * @throws {FossilError} `storage/outside-prefix` for a location no vended prefix covers,
   *   `storage/unreachable` when the store refuses.
   */
  put(location: string, bytes: Uint8Array, options?: { signal?: AbortSignal }): Promise<void>;
}

/**
 * `scope` made writable: the host is asked once for `write` on it, and each credential it vends
 * becomes an `object_store` store, routed by the longest prefix covering a location and renewed at
 * `expires − 5 min`, as a read is ({@link resolveDocuments}). What a host writes a graph through:
 * the host never signs a URL, and nothing written passes through the engine.
 *
 * `signal` abandons the wait for the credentials, rejecting with its reason.
 *
 * @throws {FossilError} `storage/host-refused` when the host rejects the request, `storage/host-silent`
 *   when it does not answer within 30 s, `storage/no-credential` when it vends nothing for the scope,
 *   `storage/malformed-credential` for a credential fossil does not read.
 */
export async function writer(host: Host, scope: Scope, { signal }: { signal?: AbortSignal } = {}): Promise<Writer> {
  await until(initFossilStorage(), signal);
  signal?.throwIfAborted();
  const held = await until(storageWriter(host, scope), signal);
  const prefixes = held.prefixes;
  return {
    prefixes,
    put: async (location, bytes, { signal: stop } = {}) => {
      stop?.throwIfAborted();
      await until(held.put(location, bytes), stop);
    },
  };
}
