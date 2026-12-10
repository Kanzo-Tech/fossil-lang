import './boot.js';

import { afterEach, describe, expect, it, vi } from 'vitest';

import { writer } from '../src/index.js';
import { countingHost, s3 } from './fixtures.js';

const JOB = 's3://b/output/job-1/';

/** A store that keeps what is put, and answers every request it was sent. */
function fakeStore() {
  const put = new Map<string, Uint8Array>();
  const seen: { method: string; url: string; headers: Headers }[] = [];
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = new Request(input, init);
      seen.push({ method: request.method, url: request.url, headers: request.headers });
      if (request.method === 'PUT') put.set(new URL(request.url).pathname, new Uint8Array(await request.arrayBuffer()));
      const response = new Response(null, { status: 200, headers: { etag: '"e"' } });
      return Object.defineProperty(response, 'url', { value: request.url });
    }),
  );
  return { put, seen };
}

afterEach(() => vi.unstubAllGlobals());

describe('writer', () => {
  it('asks once for write on the scope, and puts each file whole with that credential', async () => {
    const { put, seen } = fakeStore();
    const { host, asks } = countingHost(() => [s3(JOB, 'W')]);
    const w = await writer(host, { job: 'job-1' });
    expect(w.prefixes).toEqual([JOB]);
    await w.put(`${JOB}graph.graph.yml`, new TextEncoder().encode('name: graph'));
    await w.put(`${JOB}vertex/Person/chunk0`, new Uint8Array([1, 2, 3]));
    expect(asks).toEqual([{ scope: { job: 'job-1' }, access: 'write' }]);
    expect(new TextDecoder().decode(put.get('/b/output/job-1/graph.graph.yml'))).toBe('name: graph');
    expect(put.get('/b/output/job-1/vertex/Person/chunk0')).toEqual(new Uint8Array([1, 2, 3]));
    expect(seen[0]!.headers.get('authorization')).toMatch(/^AWS4-HMAC-SHA256 Credential=W\//);
  });

  it('refuses a location outside what was vended, before any request', async () => {
    const { seen } = fakeStore();
    const { host } = countingHost(() => [s3(JOB, 'W')]);
    const w = await writer(host, { job: 'job-1' });
    await expect(w.put('s3://b/output/job-2/x', new Uint8Array([1]))).rejects.toMatchObject({ code: 'storage/outside-prefix' });
    expect(seen).toEqual([]);
  });

  it('says a host that vends nothing', async () => {
    const { host } = countingHost(() => []);
    await expect(writer(host, { job: 'job-1' })).rejects.toMatchObject({ code: 'storage/no-credential' });
  });
});
