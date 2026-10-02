import { queryOptions, type QueryClient } from '@tanstack/react-query'

import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'
import type { ViewerScope } from './viewer'

export type AssetView = components['schemas']['AssetView']
export type AssetVariant = components['schemas']['AssetVariant']
export type PageImage = components['schemas']['PageImage']

/**
 * Where an image's file is served. The server answers 404 unless a page the viewer can see uses
 * the image where they can see it (ADR-107), so the URL itself reveals nothing.
 */
export function assetUrl(id: string, variant: AssetVariant = 'display'): string {
  return `/api/v1/assets/${id}/${variant}`
}

/** The upload limit's error and every other refusal come back as an `ApiRequestError`. */
export function uploadAsset(file: File): Promise<AssetView> {
  return unwrap(
    fetchClient.POST('/api/v1/assets', {
      // The generated type describes the form field; the request sends the file itself.
      body: { file: '' },
      bodySerializer: () => {
        const form = new FormData()
        form.append('file', file, file.name)
        return form
      },
    }),
  )
}

export const assetKeys = {
  library: (viewer: ViewerScope) => ['v', viewer.key, 'assets'] as const,
}

/** The DM's image library, newest first. */
export const assetLibraryQuery = (viewer: ViewerScope) =>
  queryOptions({
    queryKey: assetKeys.library(viewer),
    queryFn: () => unwrap(fetchClient.GET('/api/v1/assets', { headers: viewer.headers })),
  })

/** After an upload: the library shows the new image. */
export function assetsChanged(queryClient: QueryClient, viewer: ViewerScope) {
  return queryClient.invalidateQueries({ queryKey: assetKeys.library(viewer) })
}

/** Image files a browser can hand us, as the server accepts them (SPEC §9: no SVG). */
export const IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/webp', 'image/gif'] as const

export function isImageFile(file: File): boolean {
  return (IMAGE_TYPES as readonly string[]).includes(file.type)
}
