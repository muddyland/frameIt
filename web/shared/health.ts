/** Shape of GET /api/healthz (Contract 2). */
export interface Health {
  ok: boolean;
  api: number;
  version: string;
}

function isHealth(v: unknown): v is Health {
  if (typeof v !== 'object' || v === null) return false;
  const o = v as Record<string, unknown>;
  return typeof o.ok === 'boolean' && typeof o.api === 'number' && typeof o.version === 'string';
}

export async function fetchHealth(fetcher: typeof fetch = fetch): Promise<Health> {
  const res = await fetcher('/api/healthz', { headers: { Accept: 'application/json' } });
  if (!res.ok) throw new Error(`healthz answered ${res.status}`);
  const body: unknown = await res.json();
  if (!isHealth(body)) throw new Error('healthz returned an unexpected shape');
  return body;
}
