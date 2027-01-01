import { ModuleCard } from './ModuleCard'
import { ModuleInstallPanel } from './ModuleInstallPanel'

/** A module that comes with the releases and has nothing of its own to set up here (ADR-163). */
export function ListedModuleCard({ moduleKey, name }: { moduleKey: string; name: string }) {
  return (
    <ModuleCard title={name}>
      <ModuleInstallPanel moduleKey={moduleKey} name={name} />
    </ModuleCard>
  )
}
