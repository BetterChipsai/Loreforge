import { Link } from '@tanstack/react-router'
import { Search } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import type { ChatStep } from '@/api/assistant'

const FIXED = [
  'search',
  'list_universes',
  'get_page_tree',
  'list_pages',
  'list_maps',
  'whats_new',
  'describe_kind',
  'explore_links',
  'find_connection',
  'whoami',
  'create_relation',
  'update_relation',
  'delete_relation',
  'list_revisions',
  'create_pin',
  'update_pin',
  'create_area',
  'update_area',
  'list_still_hidden',
  'lookup_rules',
  'get_rules_entity',
  'ask_sourcebooks',
] as const

/** Tools whose line names the page, map or item they changed. */
const TITLED = [
  'create_page',
  'update_page',
  'set_sheet_fields',
  'set_tags',
  'trash_page',
  'restore_revision',
  'set_audience',
] as const

/**
 * One lookup the assistant made. It links to its page or map only when the server says the viewer
 * can still see it (`link`); otherwise it is the plain words it had when it happened (INV-5).
 */
export function StepLine({ step }: { step: ChatStep }) {
  const { t } = useTranslation('assistant')
  const label = step.label?.trim()
  let text: string
  if (step.tool === 'get_page') {
    text = label ? t('step.get_page', { title: label }) : t('step.get_page_untitled')
  } else if (step.tool === 'get_map') {
    text = label ? t('step.get_map', { title: label }) : t('step.get_map_untitled')
  } else if (TITLED.find((known) => known === step.tool)) {
    const titled = TITLED.find((known) => known === step.tool)!
    text = label ? t(`step.${titled}`, { title: label }) : t(`step.${titled}_untitled`)
  } else {
    const tool = FIXED.find((known) => known === step.tool)
    text = tool ? t(`step.${tool}`) : t('step.unknown')
  }
  const link = step.link
  return (
    <p className="flex items-center gap-2 text-sm text-muted [&_svg]:size-4 [&_svg]:shrink-0">
      <Search aria-hidden />
      {link?.kind === 'page' ? (
        <Link to="/p/$pageId/{-$slug}" params={{ pageId: link.id }} className="underline">
          {text}
        </Link>
      ) : link?.kind === 'map' ? (
        <Link to="/maps/$mapId" params={{ mapId: link.id }} className="underline">
          {text}
        </Link>
      ) : (
        <span className="min-w-0 break-words">{text}</span>
      )}
    </p>
  )
}
