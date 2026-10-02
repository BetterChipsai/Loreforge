import type { JSONContent } from '@tiptap/core'
import { Link } from '@tanstack/react-router'
import { HoverCard } from 'radix-ui'
import { Fragment, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'

import { type Audience, pageHref } from '@/api/content'
import type { components } from '@/api/schema.gen'
import { IMAGE_SIZE_CLASS, readImageAttrs } from '@/editor/imageLayout'
import { cn } from '@/lib/cn'

import { AssetImage } from './assets/AssetImage'
import { SealLabel } from './audience'

type MentionTarget = components['schemas']['MentionTargetView']
type MentionStatus = components['schemas']['MentionStatus']

/** What the renderer needs around a document. */
export interface RichTextContext {
  /** Mentioned pages the viewer can see (hover previews and links). */
  mentions: MentionTarget[]
  /** DM only: how each mention's target stands. */
  mentionStatus?: Map<string, MentionStatus>
  /** DM only: effective audiences of secret blocks. */
  secretEffective?: Map<string, Audience>
  /** Player names for audience chips (DM only). */
  names?: Map<string, string>
  /** DM only: actions shown on each secret block. */
  secretActions?: (block: { id: string; audience: Audience }) => ReactNode
}

const SAFE_HREF = /^(https?:|mailto:)/i

/**
 * Renders TipTap JSON as React elements (INV-7: content is data, never HTML). Unknown nodes render
 * nothing. Secret blocks only reach DMs (players get their content unwrapped), and are shown
 * sealed (docs/DESIGN.md).
 */
export function RichText({
  doc,
  context,
  className,
}: {
  doc: JSONContent | null | undefined
  context: RichTextContext
  className?: string
}) {
  if (!doc?.content?.length) return null
  return (
    <div className={cn('prose-codex font-serif text-read', className)}>
      {doc.content.map((node, index) => (
        <Block key={index} node={node} context={context} />
      ))}
    </div>
  )
}

function Blocks({ nodes, context }: { nodes: JSONContent[] | undefined; context: RichTextContext }) {
  return (
    <>
      {(nodes ?? []).map((node, index) => (
        <Block key={index} node={node} context={context} />
      ))}
    </>
  )
}

function Block({ node, context }: { node: JSONContent; context: RichTextContext }) {
  switch (node.type) {
    case 'paragraph':
      return (
        <p>
          <Inlines nodes={node.content} context={context} />
        </p>
      )
    case 'heading': {
      const level: unknown = node.attrs?.level
      const content = <Inlines nodes={node.content} context={context} />
      if (level === 3) return <h3>{content}</h3>
      if (level === 4) return <h4>{content}</h4>
      return <h2>{content}</h2>
    }
    case 'bulletList':
      return (
        <ul>
          {(node.content ?? []).map((item, index) => (
            <li key={index}>
              <Blocks nodes={item.content} context={context} />
            </li>
          ))}
        </ul>
      )
    case 'orderedList': {
      const start = typeof node.attrs?.start === 'number' ? node.attrs.start : 1
      return (
        <ol start={start}>
          {(node.content ?? []).map((item, index) => (
            <li key={index}>
              <Blocks nodes={item.content} context={context} />
            </li>
          ))}
        </ol>
      )
    }
    case 'blockquote':
      return (
        <blockquote>
          <Blocks nodes={node.content} context={context} />
        </blockquote>
      )
    case 'horizontalRule':
      return <hr />
    case 'table':
      return (
        <div className="table-scroll">
          <table>
            <tbody>
              {(node.content ?? []).map((row, rowIndex) => (
                <tr key={rowIndex}>
                  {(row.content ?? []).map((cell, cellIndex) => {
                    const Cell = cell.type === 'tableHeader' ? 'th' : 'td'
                    return (
                      <Cell
                        key={cellIndex}
                        colSpan={Number(cell.attrs?.colspan ?? 1)}
                        rowSpan={Number(cell.attrs?.rowspan ?? 1)}
                      >
                        <Blocks nodes={cell.content} context={context} />
                      </Cell>
                    )
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )
    case 'secretBlock':
      return <Sealed node={node} context={context} />
    case 'image':
      return <Figure node={node} />
    default:
      return null
  }
}

/**
 * An uploaded image (ADR-108). Without alt text it is decorative, so screen readers skip it. A
 * file that doesn't load leaves only its caption.
 */
function Figure({ node }: { node: JSONContent }) {
  const image = readImageAttrs(node.attrs)
  if (!image) return null
  return (
    <figure className={cn('my-4', IMAGE_SIZE_CLASS[image.size])}>
      <AssetImage assetId={image.assetId} alt={image.alt ?? ''} className="h-auto w-full rounded-sm" />
      {image.caption ? (
        <figcaption className="mt-2 text-center font-sans text-sm text-muted">{image.caption}</figcaption>
      ) : null}
    </figure>
  )
}

function Sealed({ node, context }: { node: JSONContent; context: RichTextContext }) {
  const id = String(node.attrs?.id ?? '')
  const audience = node.attrs?.audience as Audience | undefined
  if (!audience) return null
  return (
    <section className="seal my-4" aria-label={node.attrs?.label ? String(node.attrs.label) : undefined}>
      <div className="mb-1 flex flex-wrap items-center justify-between gap-2 font-sans">
        <SealLabel
          audience={audience}
          effective={context.secretEffective?.get(id)}
          names={context.names ?? new Map()}
          label={node.attrs?.label ? String(node.attrs.label) : null}
        />
        {context.secretActions?.({ id, audience })}
      </div>
      <Blocks nodes={node.content} context={context} />
    </section>
  )
}

function Inlines({ nodes, context }: { nodes: JSONContent[] | undefined; context: RichTextContext }) {
  return (
    <>
      {(nodes ?? []).map((node, index) => (
        <Fragment key={index}>
          <Inline node={node} context={context} />
        </Fragment>
      ))}
    </>
  )
}

function Inline({ node, context }: { node: JSONContent; context: RichTextContext }) {
  if (node.type === 'hardBreak') return <br />
  if (node.type === 'pageMention') return <Mention node={node} context={context} />
  if (node.type !== 'text' || !node.text) return null
  let element: ReactNode = node.text
  for (const mark of node.marks ?? []) {
    switch (mark.type) {
      case 'bold':
        element = <strong>{element}</strong>
        break
      case 'italic':
        element = <em>{element}</em>
        break
      case 'underline':
        element = <u>{element}</u>
        break
      case 'strike':
        element = <s>{element}</s>
        break
      case 'code':
        element = <code>{element}</code>
        break
      case 'highlight':
        element = <mark>{element}</mark>
        break
      default:
        break
    }
  }
  const link = node.marks?.find((mark) => mark.type === 'link')
  const href = typeof link?.attrs?.href === 'string' ? link.attrs.href : null
  if (href && SAFE_HREF.test(href)) {
    element = (
      <a
        href={href}
        target={link?.attrs?.target === '_blank' ? '_blank' : undefined}
        rel="noopener noreferrer nofollow"
      >
        {element}
      </a>
    )
  }
  return element
}

function Mention({ node, context }: { node: JSONContent; context: RichTextContext }) {
  const { t } = useTranslation()
  const pageId = String(node.attrs?.pageId ?? '')
  const label = String(node.attrs?.label ?? '')
  const target = context.mentions.find((mention) => mention.id === pageId)
  const status = context.mentionStatus?.get(pageId)
  if (!target) {
    // Players only get mention nodes for pages they can see; a DM sees why this one doesn't link.
    if (!status) return <>{label}</>
    return (
      <span className="mention-dead" title={t(`mention.${status}`)}>
        {label}
      </span>
    )
  }
  return (
    <HoverCard.Root openDelay={300} closeDelay={100}>
      <HoverCard.Trigger asChild>
        <Link
          {...pageHref(target)}
          className={cn('mention', status === 'narrower' && 'mention-narrower')}
          title={status === 'narrower' ? t('mention.narrower') : undefined}
        >
          {label}
        </Link>
      </HoverCard.Trigger>
      <HoverCard.Portal>
        <HoverCard.Content
          sideOffset={6}
          className="z-50 w-72 rounded-md border border-line bg-surface p-3 font-sans text-sm text-ink shadow-popover data-[state=open]:animate-fade-in"
        >
          {target.image ? (
            <AssetImage
              assetId={target.image.assetId}
              variant="thumb"
              loading="eager"
              alt={target.image.alt || target.title}
              className="mb-2 h-36 w-full rounded-sm object-cover"
            />
          ) : null}
          <p className="font-serif text-base font-semibold">{target.title}</p>
          {target.summary ? <p className="mt-1 text-muted">{target.summary}</p> : null}
        </HoverCard.Content>
      </HoverCard.Portal>
    </HoverCard.Root>
  )
}
