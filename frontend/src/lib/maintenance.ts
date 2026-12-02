/// The maintenance window: the shared client-side contract, the redirect into
/// `/maintenance`, and the fetch wrapper every payload request goes through.
///
/// A `503` carrying `{ "maintenance": true }`, a gateway `502`/`504` (what nginx
/// answers while the backend port is closed), or a network error means the app
/// is being migrated. The wrapper stashes the URL the user asked for and sends
/// the browser to `/maintenance`, where the page polls the one endpoint that is
/// answered during the window.

export const MAINTENANCE_PATH = '/maintenance'
export const MAINTENANCE_ENDPOINT = '/api/v1/maintenance'
export const MAINTENANCE_RETURN_KEY = 'bike-counter:maintenance-return-url'
export const MAINTENANCE_POLL_INTERVAL_MS = 3000

export type MaintenanceStepStatus = 'pending' | 'running' | 'done' | 'failed'

export interface MaintenanceStep {
  name: string
  status: MaintenanceStepStatus
  startedAt: string | null
  finishedAt: string | null
  lastValidatedAt: string | null
}

export interface MaintenanceSnapshot {
  active: boolean
  startedAt?: string
  serverTime: string
  steps?: MaintenanceStep[]
}

/// Thrown instead of the generic `responded with 503` error so a caller can
/// tell the maintenance redirect apart from a real failure.
export class MaintenanceModeError extends Error {
  constructor(message = 'The application is in maintenance') {
    super(message)
    this.name = 'MaintenanceModeError'
  }
}

/// The gate's 503 body is exactly `{ "maintenance": true, "retryAfterSeconds": 5 }`.
export function isMaintenancePayload(value: unknown): boolean {
  return (
    typeof value === 'object' &&
    value !== null &&
    (value as { maintenance?: unknown }).maintenance === true
  )
}

/// The current in-app path (query included), i.e. what "back to the app" must
/// restore.
function currentAppPath(): string {
  return `${window.location.pathname}${window.location.search}`
}

/// Accepts only a root-relative, same-origin path. Parsed against the current
/// origin instead of string-matching, because the URL parser normalizes forms
/// that slip through a prefix check: `//evil.com`, `/\t//evil.com` and
/// `/\evil.com` all resolve to a foreign origin. Control characters are
/// rejected up front so the parser cannot silently strip one and turn a
/// same-origin path into a protocol-relative URL.
function safeReturnPath(value: string | null): string | null {
  if (!value || !value.startsWith('/')) return null
  if (/[\u0000-\u001f\u007f]/.test(value)) return null
  let parsed: URL
  try {
    parsed = new URL(value, window.location.origin)
  } catch {
    return null
  }
  if (parsed.origin !== window.location.origin) return null
  if (!parsed.pathname.startsWith('/') || parsed.pathname.startsWith('//')) return null
  return `${parsed.pathname}${parsed.search}${parsed.hash}`
}

/// Stashes the requested URL and navigates to the maintenance page. Called from
/// the fetch wrapper, i.e. outside React, so it uses the browser navigation
/// rather than the router.
///
/// The navigation lives in a small module-level seam because jsdom's
/// `location.assign` is unforgeable (it cannot be spied on); production never
/// replaces it.
export const maintenanceNavigation: { navigate: (path: string) => void } = {
  navigate: (path) => window.location.assign(path),
}

export function enterMaintenance(): void {
  const path = safeReturnPath(currentAppPath())
  if (path === MAINTENANCE_PATH) return
  try {
    if (path) {
      // The path is the current same-origin route, constrained to a root-relative
      // form by `safeReturnPath`, re-validated on read and never rendered as
      // HTML. The taint rule cannot see the validator through `window.location`.
      sessionStorage.setItem(MAINTENANCE_RETURN_KEY, path) // NOSONAR
    }
  } catch {
    // Storage can be disabled (private mode); the page still renders and the
    // "back to the app" action falls back to the root.
  }
  maintenanceNavigation.navigate(MAINTENANCE_PATH)
}

/// Reads and clears the stashed URL. Only a root-relative, same-origin path is
/// accepted; anything else falls back to `null` so the page uses `/`.
export function takeMaintenanceReturnUrl(): string | null {
  try {
    const stored = sessionStorage.getItem(MAINTENANCE_RETURN_KEY)
    sessionStorage.removeItem(MAINTENANCE_RETURN_KEY)
    return safeReturnPath(stored)
  } catch {
    return null
  }
}

/// Whether a `503` response carries the maintenance body. A body that is not
/// JSON, or JSON without `maintenance: true`, is a real 503, not the gate.
async function hasMaintenancePayload(response: Response): Promise<boolean> {
  try {
    return isMaintenancePayload(await response.clone().json())
  } catch {
    return false
  }
}

/// Gateway statuses that mean "nothing is listening on the backend port yet".
/// nginx answers these while the backend container has not bound (or is
/// restarting inside the window), with an HTML body instead of the gate's JSON,
/// so the payload check cannot be used for them.
function isGatewayUnavailable(status: number): boolean {
  return status === 502 || status === 504
}

/// Fetches a payload and turns "the backend is in maintenance" into the
/// redirect: a network failure (`TypeError`), a `503` with the maintenance body,
/// or a `502`/`504` from the edge proxy. Every other non-ok response keeps the
/// caller's error message; a cancelled request (`AbortError`) is rethrown
/// untouched.
export async function fetchPayload(url: string, label: string): Promise<Response> {
  // Every caller passes either a literal or a path that `safeBffRequestUrl`
  // has already parsed against the BFF allowlist. Prove same-origin here as the
  // guard for the generic case, so the wrapper cannot become an SSRF gadget.
  const origin = new URL(window.location.origin)
  const target = new URL(url, origin)
  if (target.origin !== origin.origin) {
    throw new Error(`Refusing to fetch a cross-origin URL: ${url}`)
  }
  let response: Response
  try {
    // `target` is proven same-origin immediately above, and every caller passes
    // a literal or a `safeBffRequestUrl`-allowlisted path; the taint rule cannot
    // see through that validator.
    response = await fetch(`${target.pathname}${target.search}`) // NOSONAR
  } catch (error) {
    // Only a network failure (TypeError) means the backend is not listening.
    // An AbortError is a request the caller cancelled (a superseded query, a
    // component unmount) and must not bounce the user out of a form.
    if (error instanceof TypeError) enterMaintenance()
    throw error
  }
  if (response.ok) return response
  if (response.status === 503 && (await hasMaintenancePayload(response))) {
    enterMaintenance()
    throw new MaintenanceModeError(`${label} is in maintenance`)
  }
  if (isGatewayUnavailable(response.status)) {
    // The SPA is served by nginx, so a closed backend port reaches the browser
    // as a gateway error, not as a network failure. Before the backend binds
    // that is exactly the maintenance window; after it, the page's own poll
    // will report whether a window is really active.
    enterMaintenance()
    throw new MaintenanceModeError(`${label} is unreachable (${response.status})`)
  }
  throw new Error(`${label} responded with ${response.status}`)
}

/// Loads the current maintenance window. Deliberately a plain fetch: this is the
/// one request that must work while every data route is gated, so it must never
/// use [`fetchPayload`] (that would redirect in a loop).
export async function fetchMaintenance(): Promise<MaintenanceSnapshot> {
  const response = await fetch(MAINTENANCE_ENDPOINT, {
    cache: 'no-store',
    headers: { Accept: 'application/json' },
  })
  if (!response.ok) throw new Error(`maintenance status responded with ${response.status}`)
  const payload = (await response.json()) as unknown
  if (
    typeof payload !== 'object' ||
    payload === null ||
    typeof (payload as MaintenanceSnapshot).active !== 'boolean' ||
    typeof (payload as MaintenanceSnapshot).serverTime !== 'string'
  ) {
    throw new Error('maintenance status returned an invalid payload')
  }
  return payload as MaintenanceSnapshot
}

/// The step that is currently running, if any.
export function runningStep(snapshot: MaintenanceSnapshot): MaintenanceStep | null {
  return snapshot.steps?.find((step) => step.status === 'running') ?? null
}

/// Age of the running step's last real database round trip, in whole seconds.
///
/// Computed on the server clock (`serverTime - lastValidatedAt`) plus the time
/// elapsed locally since the response arrived, so neither a client clock offset
/// nor the 3 s poll interval makes the number jump backwards.
export function validationAgeSeconds(
  snapshot: MaintenanceSnapshot,
  receivedAt: number,
  now: number,
): number | null {
  const step = runningStep(snapshot)
  if (!step?.lastValidatedAt) return null
  const validatedAt = Date.parse(step.lastValidatedAt)
  const serverTime = Date.parse(snapshot.serverTime)
  if (!Number.isFinite(validatedAt) || !Number.isFinite(serverTime)) return null
  const ageMs = serverTime - validatedAt + Math.max(0, now - receivedAt)
  return Math.max(0, Math.floor(ageMs / 1000))
}
