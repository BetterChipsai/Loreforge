import { useQuery } from '@tanstack/react-query'
import { Link, useParams } from '@tanstack/react-router'
import { ChevronRight, Globe, Library, Tag, Trash2, Users } from 'lucide-react'
import { useId, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type TreeNode, treeQuery, universesQuery } from '@/api/content'
import { useViewerScope } from '@/api/viewer'
import { cn } from '@/lib/cn'
import { setCurrentUniverse, useCurrentUniverse } from '@/lib/currentUniverse'

import { NewPageButton } from './NewPageButton'

const linkClass =
  'flex min-w-0 items-center gap-2 rounded-sm px-2 py-1.5 text-sm text-ink hover:bg-ink/6 data-[status=active]:bg-ink/6 data-[status=active]:font-medium [&_svg]:size-4 [&_svg]:shrink-0'

/** Navigation: the universe switcher, the articles tree and (for DMs) administration. */
export function SidebarNav({ onNavigate }: { onNavigate?: () => void }) {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const remembered = useCurrentUniverse()
  const universes = useQuery(universesQuery(scope))
  const list = universes.data ?? []
  const universe = list.find((item) => item.id === remembered) ?? list[0]
  // Rendered twice on phones (sidebar and drawer), so ids must be unique per instance.
  const ids = { universe: useId(), articles: useId(), admin: useId() }

  return (
    <nav aria-label={t('nav.label')} className="flex flex-col gap-6 p-4">
      <section className="flex flex-col gap-2">
        <label htmlFor={ids.universe} className="px-2 text-sm font-medium text-muted">
          {t('nav.universe')}
        </label>
        {list.length > 0 ? (
          <select
            id={ids.universe}
            className="h-9 rounded-sm border border-control-border bg-surface px-2 text-sm"
            value={universe?.id ?? ''}
            onChange={(event) => setCurrentUniverse(event.target.value)}
          >
            {list.map((item) => (
              <option key={item.id} value={item.id}>
                {item.name}
              </option>
            ))}
          </select>
        ) : (
          <p className="px-2 text-sm text-muted">
            {scope.isDm ? t('nav.noUniversesDm') : t('nav.noUniverses')}
          </p>
        )}
        <Link to="/" className={linkClass} onClick={onNavigate} activeOptions={{ exact: true }}>
          <Globe aria-hidden />
          {t('nav.allUniverses')}
        </Link>
      </section>

      {universe ? (
        <section aria-labelledby={ids.articles} className="flex flex-col gap-1">
          <div className="flex items-center justify-between gap-2 px-2">
            <h2 id={ids.articles} className="text-sm font-medium text-muted">
              {t('nav.articles')}
            </h2>
            {scope.isDm ? <NewPageButton universeId={universe.id} compact /> : null}
          </div>
          <PageTree universeId={universe.id} onNavigate={onNavigate} />
        </section>
      ) : null}

      {scope.isDm ? (
        <section aria-labelledby={ids.admin} className="flex flex-col gap-1">
          <h2 id={ids.admin} className="px-2 text-sm font-medium text-muted">
            {t('nav.adminSection')}
          </h2>
          <Link to="/admin/players" className={linkClass} onClick={onNavigate}>
            <Users aria-hidden />
            {t('nav.players')}
          </Link>
          <Link to="/admin/universes" className={linkClass} onClick={onNavigate}>
            <Library aria-hidden />
            {t('nav.universes')}
          </Link>
          <Link to="/admin/tags" className={linkClass} onClick={onNavigate}>
            <Tag aria-hidden />
            {t('nav.tags')}
          </Link>
          <Link to="/admin/trash" className={linkClass} onClick={onNavigate}>
            <Trash2 aria-hidden />
            {t('nav.trash')}
          </Link>
        </section>
      ) : null}
    </nav>
  )
}

interface Branch {
  node: TreeNode
  children: Branch[]
}

function buildForest(nodes: TreeNode[]): Branch[] {
  const branches = new Map(nodes.map((node) => [node.id, { node, children: [] as Branch[] }]))
  const roots: Branch[] = []
  for (const branch of branches.values()) {
    const parent = branch.node.parentId ? branches.get(branch.node.parentId) : undefined
    if (parent) parent.children.push(branch)
    else roots.push(branch)
  }
  return roots
}

/** The articles tree of one universe, as the viewer sees it (hidden pages simply aren't there). */
function PageTree({ universeId, onNavigate }: { universeId: string; onNavigate?: (() => void) | undefined }) {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const tree = useQuery(treeQuery(scope, universeId))
  const params = useParams({ strict: false })
  const currentPage = 'pageId' in params ? String(params.pageId) : null
  const forest = useMemo(() => buildForest(tree.data ?? []), [tree.data])
  // Open the branches leading to the current page.
  const openPath = useMemo(() => {
    const path = new Set<string>()
    const parents = new Map((tree.data ?? []).map((node) => [node.id, node.parentId]))
    let cursor = currentPage ? parents.get(currentPage) : undefined
    while (cursor && !path.has(cursor)) {
      path.add(cursor)
      cursor = parents.get(cursor)
    }
    return path
  }, [tree.data, currentPage])

  if (tree.isPending) return <p className="px-2 text-sm text-muted">{t('common.loading')}</p>
  if (forest.length === 0) return <p className="px-2 text-sm text-muted">{t('nav.noPages')}</p>
  return (
    <ul className="flex flex-col">
      {forest.map((branch) => (
        <TreeItem key={branch.node.id} branch={branch} openPath={openPath} onNavigate={onNavigate} />
      ))}
    </ul>
  )
}

function TreeItem({
  branch,
  openPath,
  onNavigate,
}: {
  branch: Branch
  openPath: Set<string>
  onNavigate?: (() => void) | undefined
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState<boolean | null>(null)
  const expanded = open ?? openPath.has(branch.node.id)
  const hasChildren = branch.children.length > 0
  return (
    <li>
      <div className="flex items-center">
        {hasChildren ? (
          <button
            type="button"
            className="flex size-6 shrink-0 items-center justify-center rounded-sm text-muted hover:bg-ink/6"
            aria-expanded={expanded}
            aria-label={t(expanded ? 'nav.collapse' : 'nav.expand', { title: branch.node.title })}
            onClick={() => setOpen(!expanded)}
          >
            <ChevronRight
              className={cn('size-4 transition-transform', expanded && 'rotate-90')}
              aria-hidden
            />
          </button>
        ) : (
          <span className="size-6 shrink-0" aria-hidden />
        )}
        <Link
          to="/p/$pageId/{-$slug}"
          params={{ pageId: branch.node.id, slug: branch.node.slug }}
          className={cn(linkClass, 'flex-1 px-1.5')}
          onClick={onNavigate}
        >
          <span className="truncate">{branch.node.title}</span>
        </Link>
      </div>
      {hasChildren && expanded ? (
        <ul className="ml-3 flex flex-col border-l border-line pl-1">
          {branch.children.map((child) => (
            <TreeItem key={child.node.id} branch={child} openPath={openPath} onNavigate={onNavigate} />
          ))}
        </ul>
      ) : null}
    </li>
  )
}
