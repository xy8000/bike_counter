import { useEffect, useRef, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import { cn } from '@/lib/utils'
import {
  MAINTENANCE_POLL_INTERVAL_MS,
  fetchMaintenance,
  runningStep,
  takeMaintenanceReturnUrl,
  validationAgeSeconds,
  type MaintenanceSnapshot,
  type MaintenanceStep,
} from '@/lib/maintenance'

interface SnapshotState {
  snapshot: MaintenanceSnapshot
  /// Client clock when the response arrived; the age is measured from here.
  receivedAt: number
}

const STEP_LABEL: Record<MaintenanceStep['status'], string> = {
  pending: 'Pending',
  running: 'Running',
  done: 'Done',
  failed: 'Failed',
}

/// The badge treatment per step status (a helper, not a nested ternary, which
/// SonarCloud rejects).
function badgeVariant(status: MaintenanceStep['status']): 'default' | 'destructive' | 'secondary' {
  if (status === 'running') return 'default'
  if (status === 'failed') return 'destructive'
  return 'secondary'
}

/// The maintenance route: reachable directly and entered automatically by the
/// fetch wrapper while the backend migrates. It polls `/api/v1/maintenance`
/// every 3 s, ticks the running step's age locally every second, and returns to
/// the stashed app URL once the window is over.
export function MaintenancePage({
  pollIntervalMs = MAINTENANCE_POLL_INTERVAL_MS,
  clockIntervalMs = 1000,
}: Readonly<{ pollIntervalMs?: number; clockIntervalMs?: number }>) {
  const navigate = useNavigate()
  const [state, setState] = useState<SnapshotState | null>(null)
  const [error, setError] = useState(false)
  const [now, setNow] = useState(() => Date.now())
  const [returnUrl, setReturnUrl] = useState<string | null>(null)
  // Read the stashed URL in an effect, not in a `useState` initializer: React
  // StrictMode invokes render/initializers twice in development, and the first
  // `takeMaintenanceReturnUrl` already removed the key, so the second call
  // would hand back `null` and silently lose the target. The ref makes the
  // effect idempotent across StrictMode's mount/unmount/mount cycle too.
  const hasReadReturnUrl = useRef(false)
  useEffect(() => {
    if (hasReadReturnUrl.current) return
    hasReadReturnUrl.current = true
    setReturnUrl(takeMaintenanceReturnUrl())
  }, [])

  useEffect(() => {
    let cancelled = false
    const poll = async () => {
      try {
        const snapshot = await fetchMaintenance()
        if (!cancelled) {
          setState({ snapshot, receivedAt: Date.now() })
          setError(false)
        }
      } catch {
        // Keep the last snapshot on screen: a single failed poll must not turn
        // the page back into a blank error screen.
        if (!cancelled) setError(true)
      }
    }
    void poll()
    const interval = window.setInterval(() => void poll(), pollIntervalMs)
    return () => {
      cancelled = true
      window.clearInterval(interval)
    }
  }, [pollIntervalMs])

  useEffect(() => {
    const interval = window.setInterval(() => setNow(Date.now()), clockIntervalMs)
    return () => window.clearInterval(interval)
  }, [clockIntervalMs])

  const snapshot = state?.snapshot ?? null
  const active = snapshot?.active ?? true
  const steps = snapshot?.steps ?? []
  const current = snapshot ? runningStep(snapshot) : null
  const age = state ? validationAgeSeconds(state.snapshot, state.receivedAt, now) : null
  const failed = steps.some((step) => step.status === 'failed')

  // "Returns to the requested route by itself": only when the page was entered
  // from a stashed URL. A direct visit to `/maintenance` keeps the button.
  useEffect(() => {
    if (active || !returnUrl) return
    const timer = window.setTimeout(() => navigate(returnUrl, { replace: true }), 1500)
    return () => window.clearTimeout(timer)
  }, [active, returnUrl, navigate])

  return (
    <div
      data-testid="maintenance-page"
      className="flex min-h-screen flex-col bg-background text-foreground"
    >
      <header className="flex items-center gap-2 bg-primary px-4 py-2 font-bold text-primary-foreground shadow-md">
        <img src="/bike-icon.svg" alt="" aria-hidden="true" className="h-8 w-8" />
        <span>Bike Counter</span>
      </header>

      <main className="flex flex-1 items-center justify-center p-4">
        <Card className="w-full max-w-2xl">
          <CardHeader>
            <CardTitle>
              {active ? 'Database upgrade in progress' : 'Maintenance finished'}
            </CardTitle>
            <CardDescription>
              {active
                ? 'The database is being upgraded — this is expected and takes a few minutes.'
                : 'All migration steps are done. The app is ready.'}
            </CardDescription>
          </CardHeader>

          <CardContent className="space-y-4">
            {steps.length > 0 && (
              <ol className="space-y-2" data-testid="maintenance-steps">
                {steps.map((step) => (
                  <li
                    key={step.name}
                    data-testid="maintenance-step"
                    data-status={step.status}
                    aria-current={step.status === 'running' ? 'step' : undefined}
                    className={cn(
                      'flex items-center justify-between gap-3 rounded-md border px-3 py-2',
                      step.status === 'running' &&
                        'border-primary bg-primary/5 ring-1 ring-primary/40',
                    )}
                  >
                    <div className="min-w-0">
                      <div className="truncate font-mono text-sm" title={step.name}>
                        {step.name}
                      </div>
                      {step.status === 'running' &&
                        (age !== null ? (
                          <div
                            data-testid="maintenance-age"
                            className="text-xs text-muted-foreground"
                          >
                            updated {age} s ago
                          </div>
                        ) : (
                          <div
                            data-testid="maintenance-waiting"
                            className="text-xs text-muted-foreground"
                          >
                            waiting for the first check
                          </div>
                        ))}
                    </div>
                    <Badge variant={badgeVariant(step.status)}>{STEP_LABEL[step.status]}</Badge>
                  </li>
                ))}
              </ol>
            )}

            {failed && (
              <p role="alert" className="text-sm text-destructive">
                A migration step failed. The server will restart and retry automatically.
              </p>
            )}

            {snapshot && active && !current && !failed && (
              <p className="text-sm text-muted-foreground">Finishing up…</p>
            )}

            {state === null && !error && (
              <p className="text-sm text-muted-foreground">Connecting to the server…</p>
            )}

            {error && (
              <output className="block text-sm text-muted-foreground">
                {state === null
                  ? 'Waiting for the server…'
                  : 'Connection to the server lost — retrying…'}
              </output>
            )}

            {!active && (
              <Button type="button" onClick={() => navigate(returnUrl ?? '/', { replace: true })}>
                Back to the app
              </Button>
            )}
          </CardContent>
        </Card>
      </main>
    </div>
  )
}

export default MaintenancePage
