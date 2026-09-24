import brandJson from '../../../brand.json'

/** Product naming, read from the repository's single brand.json (shared with the server). */
export const brand = {
  productName: brandJson.productName,
} as const
