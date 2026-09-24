import { useEffect } from 'react'

import { brand } from './brand'

/** Sets `document.title` to "<title> · <product>" (or just the product name) while mounted. */
export function useDocumentTitle(title?: string): void {
  useEffect(() => {
    document.title = title ? `${title} · ${brand.productName}` : brand.productName
  }, [title])
}
