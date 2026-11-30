import type { ReactNode } from 'react'

/** A titled list of read-only facts, as Admin → Settings and Updates show them. */
export function Facts({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-2">
      <h2 className="font-serif text-xl font-semibold">{title}</h2>
      <dl className="divide-y divide-line border-y border-line">{children}</dl>
    </section>
  )
}

export function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-1 py-2 sm:flex-row sm:gap-4">
      <dt className="text-muted sm:w-64 sm:shrink-0">{label}</dt>
      <dd className="min-w-0 wrap-anywhere">{children}</dd>
    </div>
  )
}
