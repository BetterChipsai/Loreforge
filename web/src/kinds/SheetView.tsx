import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'

import { type Audience, type PageView, pageHref } from '@/api/content'
import type { RelationView } from '@/api/relations'
import type { User } from '@/api/users'
import { AssetImage } from '@/components/assets/AssetImage'
import { SealLabel } from '@/components/audience'
import { RevealActions } from '@/components/RevealActions'
import type { RichTextContext } from '@/components/RichText'
import { sameAudience } from '@/lib/audience'
import { cn } from '@/lib/cn'

import { FieldValue } from './fields/FieldValue'
import { type AccountNames, isBlockField, type MapNames, type MapTargets } from './fields/values'
import { conditionFor, type FieldMeta, type GroupMeta, groupEntries, kindMeta, type PageKind } from './meta'
import { mapTargets } from './placement'
import { kindModule } from './registry'
import { relationsOf } from './relations/select'
import {
  conditionMet,
  effectiveAudience,
  ownAudience,
  sectionAudience,
  sectionHasValues,
  type SheetData,
  sheetData,
  slotOf,
  withSectionAudience,
  withSlot,
} from './sheet'
import { useKindText } from './text'

export interface DmTools {
  pageEffective: Audience
  names: Map<string, string>
  players: User[]
  pending: boolean
  /** Saves the whole sheet (a reveal is an ordinary save, ADR-066). */
  onSave: (sheet: SheetData) => void
  /** The rich-text context of one field's document: its own secret blocks and their reveals. */
  slotContext: (group: string, field: string) => RichTextContext
  /** A relation-backed field's audience is its relation's (ADR-023). */
  onRevealRelation: (id: string, audience: Audience) => void
}

/**
 * A page's sheet in read mode (SPEC §6): the infobox (the page's image, then quick facts) beside
 * the article, then the section groups in order. Hidden and empty slots are simply absent from
 * what the server sent.
 */
export function SheetView({
  page,
  context,
  dm,
  part = 'all',
}: {
  page: PageView
  context: RichTextContext
  /** DM only: seals and reveals. */
  dm?: DmTools | undefined
  /** The infobox goes before the page body, the sections after it. */
  part?: 'infobox' | 'sections' | 'all'
}) {
  const kind = page.kind
  const meta = kindMeta(kind)
  const sheet = sheetData(page.sheet)
  const infobox = kindModule(kind).infobox
  const accounts: AccountNames = new Map(
    (page.accounts ?? []).map((account) => [account.id, account.displayName]),
  )
  const maps: MapNames = new Map((page.maps ?? []).map((map) => [map.id, map.title]))
  // Map fields open each map on this page's own pin or area there (ADR-136).
  const targets = mapTargets(page.derived)
  const relations = page.relations ?? []
  const groups = meta.groups.filter((group) => group.key !== infobox)
  const infoboxGroup = meta.groups.find((group) => group.key === infobox)
  return (
    <>
      {part !== 'sections' && (infoboxGroup || meta.allowedParents.length || page.image) ? (
        <Infobox
          page={page}
          group={infoboxGroup}
          sheet={sheet}
          context={context}
          accounts={accounts}
          maps={maps}
          targets={targets}
          relations={relations}
          dm={dm}
        />
      ) : null}
      {(part === 'infobox' ? [] : groups).map((group) => (
        <Section
          key={group.key}
          page={page}
          group={group}
          sheet={sheet}
          context={context}
          accounts={accounts}
          maps={maps}
          targets={targets}
          relations={relations}
          dm={dm}
        />
      ))}
    </>
  )
}

type FactRow = { key: string; field: FieldMeta; value: unknown } | { key: string; relations: RelationView[] }

/**
 * The facts of a group with a value the viewer can see, in display order (relation-backed fields
 * after the field they name). Rich and long text stay in the section body unless `all`.
 */
function factRows(
  kind: PageKind,
  group: GroupMeta,
  sheet: SheetData,
  relations: readonly RelationView[],
  all: boolean,
): FactRow[] {
  return groupEntries(kind, group.key).flatMap((entry): FactRow[] => {
    if ('relation' in entry) {
      const shown = relationsOf(entry.relation, relations)
      return shown.length ? [{ key: entry.relation.key, relations: shown }] : []
    }
    if (!all && isBlockField(entry.field)) return []
    const value = slotOf(sheet, group.key, entry.field.key)?.value
    return value === undefined ? [] : [{ key: entry.field.key, field: entry.field, value }]
  })
}

function RelationLinks({ relations, dm }: { relations: RelationView[]; dm?: DmTools | undefined }) {
  const { t } = useTranslation()
  return (
    <span className="flex flex-wrap gap-x-2">
      {relations.map((relation, index) => {
        const own = relation.dm
        return (
          <span key={relation.id}>
            <Link {...pageHref(relation.other)} className="underline underline-offset-2 hover:text-ink">
              {relation.other.title}
            </Link>
            {relation.descriptor ? <span className="text-muted"> ({relation.descriptor})</span> : null}
            {index < relations.length - 1 ? ',' : null}
            {dm && own && own.effectiveAudience.kind !== 'allPlayers' ? (
              <span className="flex flex-wrap items-center gap-2">
                <SealLabel audience={own.audience} effective={own.effectiveAudience} names={dm.names} />
                <RevealActions
                  audience={own.audience}
                  effective={own.effectiveAudience}
                  players={dm.players}
                  pending={dm.pending}
                  legend={t('relation.audience')}
                  size="xs"
                  onReveal={(next) => dm.onRevealRelation(relation.id, next)}
                />
              </span>
            ) : null}
          </span>
        )
      })}
    </span>
  )
}

interface SectionProps {
  page: PageView
  group: GroupMeta
  sheet: SheetData
  context: RichTextContext
  accounts: AccountNames
  maps: MapNames
  targets: MapTargets
  relations: readonly RelationView[]
  dm?: DmTools | undefined
}

/** The seal and reveal for one section or field, for DMs, when not all players see it. */
function DmSeal({
  page,
  group,
  field,
  sheet,
  dm,
}: {
  page: PageView
  group: GroupMeta
  field?: FieldMeta
  sheet: SheetData
  dm: DmTools
}) {
  const { t } = useTranslation()
  const text = useKindText()
  if (group.dmOnly) return null
  const effective = effectiveAudience(page.kind, sheet, dm.pageEffective, group.key, field)
  const container = field
    ? effectiveAudience(page.kind, sheet, dm.pageEffective, group.key)
    : dm.pageEffective
  if (effective.kind === 'allPlayers' || sameAudience(effective, container)) return null
  const condition = conditionFor(page.kind, group.key, field?.key)
  const closed = condition && !conditionMet(page.kind, sheet, group.key, field?.key)
  const own = field
    ? (slotOf(sheet, group.key, field.key)?.audience ?? effective)
    : (sheet[group.key]?.audience ?? effective)
  // The audience set on the slot itself (a DM-default field counts as set, ADR-076). Unset or
  // already all players, a reveal here would save the same sheet: a condition narrows it.
  const set = field
    ? ownAudience(field, slotOf(sheet, group.key, field.key))
    : sectionAudience(sheet, group.key)
  const revealable = set !== undefined && set.kind !== 'allPlayers'
  const reveal = (next: Audience) => {
    // "Reveal to all players" opens the slot as far as its container goes: it inherits, unless the
    // field is DM-only by default (ADR-076). "Reveal to…" sets the chosen audience.
    const inherit = next.kind === 'allPlayers' && !(field?.defaultAudience === 'dm')
    const audience = inherit ? undefined : next
    dm.onSave(
      field
        ? withSlot(sheet, group.key, field.key, { ...slotOf(sheet, group.key, field.key), audience })
        : withSectionAudience(sheet, group.key, audience),
    )
  }
  return (
    <span className="flex flex-wrap items-center gap-2">
      <SealLabel audience={own} effective={effective} names={dm.names} />
      {closed && condition ? (
        <span className="text-xs text-muted">
          {t('sheet.conditionClosed', {
            field: text.fieldLabel(page.kind, condition.when[1]),
            value: text.option(page.kind, condition.when[1], condition.equals),
          })}
        </span>
      ) : !revealable ? (
        condition ? (
          <span className="text-xs text-muted">
            {t('sheet.conditionNarrowed', { field: text.fieldLabel(page.kind, condition.when[1]) })}
          </span>
        ) : null
      ) : (
        <RevealActions
          audience={own}
          effective={effective}
          players={dm.players}
          pending={dm.pending}
          legend={t('sheet.whoSees')}
          size="xs"
          onReveal={reveal}
        />
      )}
    </span>
  )
}

function Infobox({
  page,
  group,
  sheet,
  context,
  accounts,
  maps,
  targets,
  relations,
  dm,
}: Omit<SectionProps, 'group'> & { group: GroupMeta | undefined }) {
  const { t } = useTranslation()
  const text = useKindText()
  const kind = page.kind
  const parent = kindMeta(kind).allowedParents.length ? page.ancestors?.at(-1) : undefined
  const rows: { key: string; label: string; value: React.ReactNode; field?: FieldMeta }[] = []
  if (parent) {
    rows.push({
      key: 'locatedIn',
      label: t('page.locatedIn'),
      value: (
        <Link {...pageHref(parent)} className="underline underline-offset-2 hover:text-ink">
          {parent.title}
        </Link>
      ),
    })
  }
  for (const row of group ? factRows(kind, group, sheet, relations, true) : []) {
    rows.push({
      key: row.key,
      label: text.fieldLabel(kind, row.key),
      value:
        'relations' in row ? (
          <RelationLinks relations={row.relations} dm={dm} />
        ) : (
          <FieldValue
            kind={kind}
            field={row.field}
            value={row.value}
            context={dm ? dm.slotContext(group?.key ?? '', row.field.key) : context}
            accounts={accounts}
            maps={maps}
            mapTargets={targets}
            isDm={Boolean(dm)}
          />
        ),
      ...('field' in row ? { field: row.field } : {}),
    })
  }
  const image = page.image
  if (rows.length === 0 && !image && !dm) return null
  return (
    <aside
      aria-label={t('sheet.infobox', { kind: text.kindName(kind) })}
      className="mt-6 rounded-sm border border-line bg-surface p-4 xl:float-right xl:mb-4 xl:ml-8 xl:w-80"
    >
      {/* The portrait or cover (ADR-105): seen with the page, so it carries no seal. Kept short
          on phones, so the quick facts stay near the top. */}
      {image ? (
        <AssetImage
          assetId={image.assetId}
          alt={image.alt ?? page.title}
          loading="eager"
          className="mx-auto mb-3 block max-h-80 w-auto max-w-full rounded-sm xl:max-h-[28rem]"
        />
      ) : null}
      <p className="mb-2 text-xs font-medium text-muted">{text.kindName(kind)}</p>
      {group && dm ? <DmSeal page={page} group={group} sheet={sheet} dm={dm} /> : null}
      <dl className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-x-3 gap-y-2 text-sm">
        {rows.map((row) => (
          <div key={row.key} className="contents">
            <dt className="text-muted">{row.label}</dt>
            <dd className="min-w-0">
              {row.value}
              {dm && row.field && group ? (
                <DmSeal page={page} group={group} field={row.field} sheet={sheet} dm={dm} />
              ) : null}
            </dd>
          </div>
        ))}
      </dl>
    </aside>
  )
}

function Section({ page, group, sheet, context, accounts, maps, targets, relations, dm }: SectionProps) {
  const text = useKindText()
  const kind = page.kind
  const inline = factRows(kind, group, sheet, relations, false)
  if (!sectionHasValues(sheet, group) && inline.length === 0) return null
  const headingId = `section-${group.key}`
  const blocks = group.fields.filter(isBlockField)
  return (
    <section
      aria-labelledby={headingId}
      className={cn('mt-10', group.dmOnly && 'seal')}
      data-dm-section={group.dmOnly ? '' : undefined}
    >
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line pb-1">
        <h2 id={headingId} className="font-serif text-xl font-semibold">
          {text.group(kind, group.key)}
        </h2>
        {dm ? <DmSeal page={page} group={group} sheet={sheet} dm={dm} /> : null}
      </div>
      {inline.length ? (
        <dl className="mt-3 grid grid-cols-[minmax(0,1fr)_minmax(0,2fr)] gap-x-4 gap-y-2 text-sm">
          {inline.map((row) => (
            <div key={row.key} className="contents">
              <dt className="text-muted">{text.fieldLabel(kind, row.key)}</dt>
              <dd>
                {'relations' in row ? (
                  <RelationLinks relations={row.relations} dm={dm} />
                ) : (
                  <>
                    <FieldValue
                      kind={kind}
                      field={row.field}
                      value={row.value}
                      context={dm ? dm.slotContext(group.key, row.field.key) : context}
                      accounts={accounts}
                      maps={maps}
                      mapTargets={targets}
                      isDm={Boolean(dm)}
                    />
                    {dm ? <DmSeal page={page} group={group} field={row.field} sheet={sheet} dm={dm} /> : null}
                  </>
                )}
              </dd>
            </div>
          ))}
        </dl>
      ) : null}
      {blocks.map((field) => {
        const value = slotOf(sheet, group.key, field.key)?.value
        if (value === undefined) return null
        return (
          <div key={field.key} className="mt-5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h3 className="text-sm font-medium text-muted">{text.fieldLabel(kind, field.key)}</h3>
              {dm ? <DmSeal page={page} group={group} field={field} sheet={sheet} dm={dm} /> : null}
            </div>
            <div className="mt-1">
              <FieldValue
                kind={kind}
                field={field}
                value={value}
                context={dm ? dm.slotContext(group.key, field.key) : context}
                accounts={accounts}
                maps={maps}
                mapTargets={targets}
                isDm={Boolean(dm)}
              />
            </div>
          </div>
        )
      })}
    </section>
  )
}
