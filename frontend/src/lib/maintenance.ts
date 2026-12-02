/// The maintenance window: the shared client-side contract, the redirect into
/// `/maintenance`, and the fetch wrapper every payload request goes through.
///
/// A `503` carrying `{ "maintenance": true }` (or a network error, which is what
/// a closed port looks like before the backend binds) means the app is being
/// migrated. The wrapper stashes the URL the user asked for and sends the
/// browser to `/maintenance`, where the page polls the one endpoint that is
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

/// Accepts only a root-relative, same-origin path (no protocol-relative form,
/// no backslashes). Used on both ends of the session storage round trip.
function safeReturnPath(value: string | null): string | null {
  if (!value || !value.startsWith('/') || value.startsWith('//') || value.includes('\\')) {
    return null
  }
  return value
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

/// Fetches a payload and turns "the backend is in maintenance" into the
/// redirect: a network error (closed socket) or a `503` with the maintenance
/// body. Every other non-ok response keeps the caller's error message.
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
    enterMaintenance()
    throw error
  }
  if (response.ok) return response
  if (response.status === 503 && (await hasMaintenancePayload(response))) {
    enterMaintenance()
    throw new MaintenanceModeError(`${label} is in maintenance`)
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
