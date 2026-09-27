import { useEffect, useRef } from 'react'

/**
 * After a failed submit, moves focus to the form's first invalid control, so screen readers read
 * the error it is described by (`Field` wires `aria-invalid` and `aria-describedby`). Errors that
 * name no field show as a `role="alert"`, which announces itself.
 *
 * `failure` must be a new value for every failed attempt: a mutation's `error`, or a fresh object
 * from a client-side check. Attach the returned ref to the `<form>`.
 */
export function useFocusOnError(failure: unknown) {
  const ref = useRef<HTMLFormElement>(null)
  useEffect(() => {
    if (!failure) return
    ref.current?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus()
  }, [failure])
  return ref
}
