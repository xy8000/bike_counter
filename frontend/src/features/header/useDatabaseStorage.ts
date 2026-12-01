import { useEffect, useState } from 'react'
import { fetchDatabaseStorage } from './api'
import type { DatabaseStorage } from './types'

/// Load the database storage footprint for the header info dialog.
///
/// The request is issued when the hook mounts — the dialog only renders while it
/// is open, so nothing about storage is fetched on page load. A response that
/// arrives after the dialog was closed (unmount) is ignored.
export function useDatabaseStorage() {
  const [storage, setStorage] = useState<DatabaseStorage | null>(null)
  const [error, setError] = useState(false)

  useEffect(() => {
    let active = true
    fetchDatabaseStorage()
      .then((data) => {
        if (active) setStorage(data)
      })
      .catch(() => {
        if (active) setError(true)
      })
    return () => {
      active = false
    }
  }, [])

  return { storage, error }
}
