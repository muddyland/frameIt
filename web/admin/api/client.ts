/**
 * The admin UI's one way to talk to `/api`.
 *
 * Every request goes to `/api` on this origin (the path is appended to that
 * prefix, never used as a URL), so the CSRF token can't be sent anywhere else.
 * The session itself is an HttpOnly cookie the browser attaches; script never
 * sees it.
 */
import { readLines } from './lines';
import type { Session } from './types';

/** The body of the one 403 that means "fetch a new token and try again" (`csrf_rejected` in auth.rs). */
const CSRF_REJECTED = 'CSRF token missing or invalid';

/** A failed request. `status` is 0 when no answer arrived at all. */
export class ApiError extends Error {
  readonly status: number;
  /** Seconds from `Retry-After`, on a 429. */
  readonly retryAfter: number | null;
  /**
   * The body's `code`, when the server sent one: the agent relay marks a
   * refused command with it (`busy`, `failed`, …), and the UI words those
   * cases its own way.
   */
  readonly code: string | null;

  constructor(
    status: number,
    detail: string,
    retryAfter: number | null = null,
    code: string | null = null,
  ) {
    super(detail);
    this.name = 'ApiError';
    this.status = status;
    this.retryAfter = retryAfter;
    this.code = code;
  }
}

export type Method = 'GET' | 'POST' | 'PATCH' | 'DELETE';

export interface RequestOptions {
  /** Sent as JSON, or as it is when it's a FormData (uploads). */
  body?: unknown;
  signal?: AbortSignal;
  /** Give up after this long. Unset: wait as long as the browser does. */
  timeoutMs?: number;
  /**
   * This request is itself a sign-in, so a 401 means "wrong password" and
   * belongs to the form, not to the global "you were signed out" handling.
   */
  signIn?: boolean;
  /**
   * This request replaces the session, or the replacement may be waiting for
   * it. Its own 401 never waits for the replacement (see `send`): that would
   * be waiting for itself.
   */
  sessionChange?: boolean;
  /** Told the status of a successful answer, where 200 and 201 mean different things. */
  onStatus?: (status: number) => void;
}

export class ApiClient {
  /** The current session's CSRF token; null while signed out. */
  csrf: string | null = null;
  /** Runs when the server no longer accepts the session. The router sets it. */
  onUnauthorized: () => void = () => {};

  private refreshing: Promise<boolean> | null = null;
  /** The [`replaceSession`] under way. When it succeeds, `csrf` already holds the new token. */
  private replacing: Promise<unknown> | null = null;

  get<T>(path: string, opts?: RequestOptions) {
    return this.request<T>('GET', path, opts);
  }

  post<T>(path: string, body?: unknown, opts?: RequestOptions) {
    return this.request<T>('POST', path, { ...opts, body });
  }

  patch<T>(path: string, body?: unknown, opts?: RequestOptions) {
    return this.request<T>('PATCH', path, { ...opts, body });
  }

  delete<T>(path: string, opts?: RequestOptions) {
    return this.request<T>('DELETE', path, opts);
  }

  async request<T>(method: Method, path: string, opts: RequestOptions = {}): Promise<T> {
    const signal = withTimeout(opts);
    const res = await this.send(method, path, { ...opts, signal }, 'application/json');
    opts.onStatus?.(res.status);
    if (res.status === 204) return undefined as T;
    try {
      return (await res.json()) as T;
    } catch {
      if (signal?.aborted) throw abortError(signal);
      // A 200 that isn't JSON is something in between answering for the
      // server, typically a proxy's own page.
      throw new ApiError(res.status, 'The server sent an unexpected answer', null);
    }
  }

  /**
   * A `text/plain` response, one line at a time without its newline:
   *
   *     for await (const line of api.streamLines('POST', path, { signal })) …
   *
   * The loop ends when the response does, and throws an [`ApiError`] with
   * status 0 if the connection breaks first, so a cut-off run never looks
   * finished. Leaving the loop closes the connection. To stop while no output
   * is arriving, abort `signal`: only that interrupts a pending read.
   */
  async *streamLines(
    method: Method,
    path: string,
    opts: Omit<RequestOptions, 'timeoutMs' | 'signIn'> = {},
  ): AsyncGenerator<string, void, void> {
    const res = await this.send(method, path, opts, 'text/plain');
    if (!res.body) return;
    try {
      yield* readLines(res.body);
    } catch {
      if (opts.signal?.aborted) throw abortError(opts.signal);
      throw new ApiError(0, 'The connection to the server was lost');
    }
  }

  /** `GET /auth/session`, keeping the CSRF token it returns. */
  async loadSession(): Promise<Session> {
    const session = await this.get<Session>('/auth/session', {
      timeoutMs: 15_000,
      sessionChange: true,
    });
    this.csrf = session.csrf;
    return session;
  }

  /**
   * A POST that ends the current session and answers with its successor, whose
   * CSRF token is kept. The server refuses the old cookie before that answer
   * gets here, so until it does, a 401 on any other request proves nothing.
   */
  async replaceSession<T extends { csrf: string }>(path: string, body: unknown): Promise<T> {
    const replacing = this.post<T>(path, body, { sessionChange: true }).then((answer) => {
      this.csrf = answer.csrf;
      return answer;
    });
    this.replacing = replacing;
    try {
      return await replacing;
    } finally {
      if (this.replacing === replacing) this.replacing = null;
    }
  }

  /**
   * Sends the request, at most twice. Both retries are safe for any method:
   * the server rejects a bad CSRF token or session before the handler runs.
   */
  private async send(
    method: Method,
    path: string,
    opts: RequestOptions,
    accept: string,
  ): Promise<Response> {
    for (let attempt = 1; ; attempt++) {
      const sentWith = this.csrf;
      const res = await this.fetchOnce(method, path, opts, accept);
      if (res.ok) return res;
      const err = await toApiError(res);
      if (attempt === 1) {
        // The token goes stale when another tab signs in again. Only this
        // exact 403 is retried; any other is a real refusal to show.
        if (err.status === 403 && err.message === CSRF_REJECTED) {
          if (await this.refreshCsrf(sentWith)) continue;
          throw err;
        }
        // The session was replaced while this request was on its way (a poll
        // crossing a password change). The 401 is about the old cookie. It can
        // arrive before the new token does, so let a replacement finish first.
        if (err.status === 401 && !opts.signIn && !opts.sessionChange && this.replacing) {
          await settled(this.replacing, opts.signal);
        }
        if (err.status === 401 && !opts.signIn && this.csrf !== null && this.csrf !== sentWith) {
          continue;
        }
      }
      if (err.status === 401 && !opts.signIn) this.onUnauthorized();
      throw err;
    }
  }

  private async fetchOnce(
    method: Method,
    path: string,
    opts: RequestOptions,
    accept: string,
  ): Promise<Response> {
    const headers: Record<string, string> = { Accept: accept };
    if (method !== 'GET' && this.csrf !== null) headers['X-CSRF-Token'] = this.csrf;
    let body: BodyInit | undefined;
    if (opts.body instanceof FormData) {
      // No Content-Type: the browser adds it with the multipart boundary.
      body = opts.body;
    } else if (opts.body !== undefined) {
      headers['Content-Type'] = 'application/json';
      body = JSON.stringify(opts.body);
    }
    try {
      return await fetch(`/api${path}`, {
        method,
        headers,
        body,
        signal: opts.signal,
        credentials: 'same-origin',
      });
    } catch {
      if (opts.signal?.aborted) throw abortError(opts.signal);
      throw new ApiError(0, "Can't reach the server");
    }
  }

  /**
   * Replaces a rejected token; false if that wasn't possible. Requests that
   * fail together share one refresh.
   */
  private refreshCsrf(rejected: string | null): Promise<boolean> {
    if (this.csrf !== null && this.csrf !== rejected) return Promise.resolve(true);
    this.refreshing ??= this.loadSession()
      .then(
        () => true,
        () => false,
      )
      .finally(() => {
        this.refreshing = null;
      });
    return this.refreshing;
  }
}

function withTimeout({ signal, timeoutMs }: RequestOptions): AbortSignal | undefined {
  if (timeoutMs === undefined) return signal;
  const timeout = AbortSignal.timeout(timeoutMs);
  return signal ? AbortSignal.any([signal, timeout]) : timeout;
}

/** Waits for `p` to succeed or fail, no matter which. Throws if `signal` aborts first. */
async function settled(p: Promise<unknown>, signal?: AbortSignal): Promise<void> {
  let stop = () => {};
  const aborted = new Promise<void>((resolve) => {
    stop = resolve;
    signal?.addEventListener('abort', stop);
  });
  if (!signal?.aborted) await Promise.race([p.catch(() => {}), aborted]);
  signal?.removeEventListener('abort', stop);
  if (signal?.aborted) throw abortError(signal);
}

/** What to throw for an aborted request: our own timeout is an error to show, the caller's abort isn't. */
function abortError(signal: AbortSignal): unknown {
  const reason: unknown = signal.reason;
  if (reason instanceof Error && reason.name === 'TimeoutError') {
    return new ApiError(0, 'The server took too long to answer');
  }
  return reason;
}

async function toApiError(res: Response): Promise<ApiError> {
  let detail: string | null = null;
  let code: string | null = null;
  try {
    const body: unknown = await res.json();
    if (typeof body === 'object' && body !== null) {
      const record = body as Record<string, unknown>;
      if (typeof record.detail === 'string' && record.detail !== '') detail = record.detail;
      if (typeof record.code === 'string' && record.code !== '') code = record.code;
    }
  } catch {
    // Not ours (a proxy's HTML error page): the status is all there is to say.
  }
  const retry = res.headers.get('Retry-After');
  const seconds = retry !== null && /^\d{1,9}$/.test(retry) ? Number(retry) : null;
  return new ApiError(
    res.status,
    detail ?? `The server answered with an error (${res.status})`,
    seconds,
    code,
  );
}

export const api = new ApiClient();
