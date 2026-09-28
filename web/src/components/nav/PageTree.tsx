import { useQuery } from '@tanstack/react-query'
import { Link, useParams } from '@tanstack/react-router'
import { ChevronRight } from 'lucide-react'
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type TreeNode, treeQuery } from '@/api/content'
import { useViewerScope } from '@/api/viewer'
import type { PageKind } from '@/kinds/meta'
import { kindModule } from '@/kinds/registry'
import { cn } from '@/lib/cn'

import { navLinkClass } from './styles'

interface Branch {
  node: TreeNode
  children: Branch[]
}

/** The forest of the given nodes; a node whose parent isn't among them becomes a root. */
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

/**
 * A tree of one universe's pages of some kinds, as the viewer sees it (hidden pages simply aren't
 * there): the articles tree, or the regions & sites tree.
 */
export function PageTree({
  universeId,
  kinds,
  empty,
  onNavigate,
}: {
  universeId: string
  kinds: readonly PageKind[]
  /** Shown when the viewer sees no such page. */
  empty: string
  onNavigate?: (() => void) | undefined
}) {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const tree = useQuery(treeQuery(scope, universeId))
  const params = useParams({ strict: false })
  const currentPage = 'pageId' in params ? String(params.pageId) : null
  const nodes = useMemo(
    () => (tree.data ?? []).filter((node) => kinds.includes(node.kind)),
    [tree.data, kinds],
  )
  const forest = useMemo(() => buildForest(nodes), [nodes])
  const showIcons = kinds.length > 1
  // Open the branches leading to the current page.
  const openPath = useMemo(() => {
    const path = new Set<string>()
    const parents = new Map(nodes.map((node) => [node.id, node.parentId]))
    let cursor = currentPage ? parents.get(currentPage) : undefined
    while (cursor && !path.has(cursor)) {
      path.add(cursor)
      cursor = parents.get(cursor)
    }
    return path
  }, [nodes, currentPage])

  if (tree.isPending) return <p className="px-2 text-sm text-muted">{t('common.loading')}</p>
  if (forest.length === 0) return <p className="px-2 text-sm text-muted">{empty}</p>
  return (
    <ul className="flex flex-col">
      {forest.map((branch) => (
        <TreeItem
          key={branch.node.id}
          branch={branch}
          openPath={openPath}
          showIcons={showIcons}
          onNavigate={onNavigate}
        />
      ))}
    </ul>
  )
}

function TreeItem({
  branch,
  openPath,
  showIcons,
  onNavigate,
}: {
  branch: Branch
  openPath: Set<string>
  showIcons: boolean
  onNavigate?: (() => void) | undefined
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState<boolean | null>(null)
  const expanded = open ?? openPath.has(branch.node.id)
  const hasChildren = branch.children.length > 0
  const Icon = kindModule(branch.node.kind).icon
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
          className={cn(navLinkClass, 'flex-1 px-1.5')}
          onClick={onNavigate}
        >
          {showIcons ? <Icon aria-hidden className="text-muted" /> : null}
          <span className="truncate">{branch.node.title}</span>
        </Link>
      </div>
      {hasChildren && expanded ? (
        <ul className="ml-3 flex flex-col border-l border-line pl-1">
          {branch.children.map((child) => (
            <TreeItem
              key={child.node.id}
              branch={child}
              openPath={openPath}
              showIcons={showIcons}
              onNavigate={onNavigate}
            />
          ))}
        </ul>
      ) : null}
    </li>
  )
}
