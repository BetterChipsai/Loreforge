import L from 'leaflet'

interface TileRecord {
  el: HTMLImageElement
  coords: L.Coords
}

interface TileLayerInternals {
  _tiles: Record<string, TileRecord | undefined>
  _tileZoom?: number
  _map?: L.Map
}

type Internal = L.TileLayer & TileLayerInternals

const gridLayer = L.GridLayer.prototype as unknown as {
  _removeTile(this: Internal, key: string): void
  _tileReady(this: Internal, coords: L.Coords, error: Error | undefined, tile: HTMLElement): void
}

/**
 * Leaflet's tile layer, except for how it cancels a tile it no longer wants. Leaflet points the
 * tile at a `data:` GIF, which the CSP's `img-src 'self'` blocks (and reports). Removing the
 * tile's `src` stops it just as well (ADR-113).
 */
export const QuietTileLayer = L.TileLayer.extend({
  _abortLoading(this: Internal) {
    for (const key of Object.keys(this._tiles)) {
      const tile = this._tiles[key]
      if (!tile || tile.coords.z === this._tileZoom) continue
      const element = tile.el
      element.onload = null
      element.onerror = null
      if (!element.complete) {
        element.removeAttribute('src')
        element.remove()
        delete this._tiles[key]
        this.fire('tileabort', { tile: element, coords: tile.coords })
      }
    }
  },

  _removeTile(this: Internal, key: string) {
    const tile = this._tiles[key]
    if (!tile) return
    tile.el.removeAttribute('src')
    gridLayer._removeTile.call(this, key)
  },

  _tileReady(this: Internal, coords: L.Coords, error: Error | undefined, tile: HTMLElement) {
    // A cancelled tile's late events change nothing.
    if (!this._map || (tile && !tile.getAttribute('src'))) return
    gridLayer._tileReady.call(this, coords, error, tile)
  },
}) as unknown as new (url: string, options?: L.TileLayerOptions) => L.TileLayer
