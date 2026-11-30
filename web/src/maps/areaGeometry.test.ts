import { describe, expect, it } from 'vitest'

import type { AreaShape } from '@/api/maps'
import openapi from '@/api/openapi.json'

import {
  clampShape,
  drawOrder,
  edgeMidpoint,
  insertVertex,
  labelPoint,
  MAX_AREA_POINTS,
  maxRadius,
  MIN_AREA_POINTS,
  moveRectCorner,
  moveVertex,
  parseAreaShape,
  pointInPolygon,
  type PolygonShape,
  radiusHandle,
  rectangleCorners,
  type RectangleShape,
  removeVertex,
  roundShape,
  shapeArea,
  shapeBox,
  shapeSignature,
  stackKey,
  translateShape,
  withRadius,
} from './areaGeometry'

const polygon = (...points: [number, number][]): AreaShape => ({
  kind: 'polygon',
  points: points.map(([x, y]) => ({ x, y })),
})
const rectangle = (x: number, y: number, width: number, height: number): AreaShape => ({
  kind: 'rectangle',
  x,
  y,
  width,
  height,
})
const circle = (x: number, y: number, radius: number): AreaShape => ({ kind: 'circle', x, y, radius })

/** `n` corners on a circle of radius 200 around (500, 250), like the server's test `ring`. */
function ring(n: number): [number, number][] {
  return Array.from({ length: n }, (_, i) => {
    const angle = (2 * Math.PI * i) / n
    return [500 + 200 * Math.cos(angle), 250 + 200 * Math.sin(angle)] as [number, number]
  })
}

const image = { width: 1000, height: 500 }

describe('the shape rule, as the server checks it (crates/domain/src/maps/tests.rs)', () => {
  const parse = (shape: AreaShape) => parseAreaShape(shape, image)
  const passes = (shape: AreaShape) => expect(parse(shape)).toEqual(shape)
  const fails = (shape: AreaShape) => expect(parse(shape)).toBeNull()

  it('keeps 3–500 corners once repeats in a row and a closing point are dropped', () => {
    const a: [number, number] = [0, 0]
    const b: [number, number] = [10, 0]
    const c: [number, number] = [5, 8]
    passes(polygon(a, b, c))
    fails(polygon(a, b))
    fails(polygon())
    expect(parse(polygon(a, b, c, a))).toEqual(polygon(a, b, c))
    expect(parse(polygon(a, a, b, c))).toEqual(polygon(a, b, c))
    expect(parse(polygon(a, b, b, c, c, a, a))).toEqual(polygon(a, b, c))
    fails(polygon(a, b, a))
    passes(polygon(...ring(MAX_AREA_POINTS)))
    fails(polygon(...ring(MAX_AREA_POINTS + 1)))
    const closed = ring(MAX_AREA_POINTS)
    closed.push(closed[0] ?? a)
    expect(parse(polygon(...closed))).toEqual(polygon(...ring(MAX_AREA_POINTS)))
    closed.splice(1, 0, closed[0] ?? a)
    expect(parse(polygon(...closed))).toEqual(polygon(...ring(MAX_AREA_POINTS)))
    fails(polygon(...Array.from({ length: 10_000 }, () => a)))
    expect(MIN_AREA_POINTS).toBe(3)
  })

  it('refuses corners all on one line, but lets a polygon cross itself (a bowtie)', () => {
    fails(polygon([0, 0], [5, 5], [10, 10]))
    fails(polygon([0, 0], [10, 10], [5, 5], [20, 20]))
    passes(polygon([0, 0], [10, 10], [10, 0], [0, 10]))
  })

  it('needs a box at least 1 px wide and 1 px high', () => {
    passes(polygon([0, 0], [1, 0], [0, 1]))
    fails(polygon([0, 0], [100, 0], [50, 0.5]))
    fails(polygon([0, 0], [0.9, 0], [0, 50]))
  })

  it('keeps every corner on the image, edges included', () => {
    passes(polygon([0, 0], [1000, 500], [0, 500]))
    fails(polygon([0, 0], [1000.1, 500], [0, 500]))
    fails(polygon([-0.1, 0], [1000, 500], [0, 500]))
    fails(polygon([0, 0], [1000, 500.1], [0, 500]))
  })

  it('needs a rectangle’s sides to be at least 1 px, entirely on the image', () => {
    passes(rectangle(0, 0, 1000, 500))
    passes(rectangle(10, 10, 1, 1))
    fails(rectangle(0.5, 0, 1000, 500))
    fails(rectangle(0, 0, 1000, 500.5))
    fails(rectangle(-1, 0, 10, 10))
    fails(rectangle(10, 10, 0, 10))
    fails(rectangle(10, 10, -5, 10))
    fails(rectangle(10, 10, 0.5, 1))
    fails(rectangle(10, 10, 1, 0.9))
  })

  it('needs a circle’s radius to be at least 0.5 px, with the whole circle on the image', () => {
    const square = { width: 100, height: 100 }
    expect(parseAreaShape(circle(50, 50, 50), square)).toEqual(circle(50, 50, 50))
    for (const further of [
      circle(50, 50, 51),
      circle(51, 50, 50),
      circle(49, 50, 50),
      circle(50, 51, 50),
      circle(50, 49, 50),
    ]) {
      expect(parseAreaShape(further, square), JSON.stringify(further)).toBeNull()
    }
    passes(circle(0.5, 0.5, 0.5))
    passes(circle(999.5, 499.5, 0.5))
    fails(circle(10, 10, 0.49))
    fails(circle(10, 10, 0))
    fails(circle(10, 10, -1))
    fails(circle(-1, 10, 0.5))
    fails(circle(1001, 10, 0.5))
  })

  it('needs every number to be finite', () => {
    for (const bad of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
      fails(polygon([0, 0], [10, 0], [bad, 8]))
      fails(polygon([0, 0], [10, 0], [5, 8], [5, bad]))
      fails(rectangle(bad, 0, 10, 10))
      fails(rectangle(0, bad, 10, 10))
      fails(rectangle(0, 0, bad, 10))
      fails(rectangle(0, 0, 10, bad))
      fails(circle(bad, 10, 1))
      fails(circle(10, bad, 1))
      fails(circle(10, 10, bad))
    }
  })

  it('allows as many corners as the API says', () => {
    const shape = openapi.components.schemas.AreaShape.oneOf[0] as {
      properties: { points: { minItems: number; maxItems: number } }
    }
    expect(shape.properties.points.maxItems).toBe(MAX_AREA_POINTS)
    expect(shape.properties.points.minItems).toBe(MIN_AREA_POINTS)
  })
})

describe('measuring areas', () => {
  it('boxes every kind of shape', () => {
    expect(shapeBox(polygon([10, 40], [50, 5], [30, 90]))).toEqual({ minX: 10, minY: 5, maxX: 50, maxY: 90 })
    expect(shapeBox(rectangle(10, 20, 30, 40))).toEqual({ minX: 10, minY: 20, maxX: 40, maxY: 60 })
    expect(shapeBox(circle(50, 60, 10))).toEqual({ minX: 40, minY: 50, maxX: 60, maxY: 70 })
  })

  it('measures what each covers', () => {
    expect(shapeArea(polygon([0, 0], [10, 0], [10, 10], [0, 10]))).toBe(100)
    expect(shapeArea(polygon([0, 0], [0, 10], [10, 10], [10, 0]))).toBe(100)
    expect(shapeArea(rectangle(5, 5, 20, 3))).toBe(60)
    expect(shapeArea(circle(50, 50, 10))).toBeCloseTo(Math.PI * 100)
  })

  it('draws the largest first, ties by id', () => {
    const areas = [
      { id: 'b', shape: rectangle(0, 0, 10, 10) },
      { id: 'town', shape: circle(50, 50, 5) },
      { id: 'kingdom', shape: rectangle(0, 0, 1000, 500) },
      { id: 'a', shape: rectangle(20, 20, 10, 10) },
    ]
    expect(drawOrder(areas).map((area) => area.id)).toEqual(['kingdom', 'a', 'b', 'town'])
    expect(drawOrder([...areas].reverse())).toEqual(drawOrder(areas))
  })

  it('draws a self-crossing polygon under what lies inside it, though its loops cancel out', () => {
    // A bowtie, whose signed area is 0; the town lies in its left loop.
    const bowtie = polygon([0, 0], [1000, 1000], [1000, 0], [0, 1000])
    if (bowtie.kind !== 'polygon') throw new Error('not a polygon')
    expect(shapeArea(bowtie)).toBe(0)
    expect(pointInPolygon(bowtie.points, { x: 200, y: 500 })).toBe(true)
    const areas = [
      { id: 'town', shape: circle(200, 500, 50) },
      { id: 'bowtie', shape: bowtie },
    ]
    expect(drawOrder(areas).map((area) => area.id)).toEqual(['bowtie', 'town'])
  })

  it('draws a shape over a larger one with the same box (a circle in its square)', () => {
    const areas = [
      { id: 'a-circle', shape: circle(50, 50, 50) },
      { id: 'b-diamond', shape: polygon([50, 0], [100, 50], [50, 100], [0, 50]) },
      { id: 'c-square', shape: rectangle(0, 0, 100, 100) },
    ]
    expect(drawOrder(areas).map((area) => area.id)).toEqual(['c-square', 'a-circle', 'b-diamond'])
  })

  it('keys a stack by the areas and the kinds of their shapes, in order', () => {
    const square = { id: 'a', shape: rectangle(0, 0, 10, 10) }
    const town = { id: 'b', shape: circle(5, 5, 2) }
    expect(stackKey([square, town])).toBe('a:rectangle b:circle')
    expect(stackKey([town, square])).not.toBe(stackKey([square, town]))
    // The same area as another kind of shape is a new path, so a new key.
    expect(stackKey([{ ...square, shape: circle(5, 5, 5) }, town])).not.toBe(stackKey([square, town]))
    // Moving or resizing keeps the path.
    expect(stackKey([{ ...square, shape: rectangle(1, 1, 20, 20) }, town])).toBe(stackKey([square, town]))
  })

  it('tells inside from outside by the even-odd rule, counting a corner on the ray once', () => {
    const diamond = polygon([50, 0], [100, 50], [50, 100], [0, 50])
    if (diamond.kind !== 'polygon') throw new Error('not a polygon')
    expect(pointInPolygon(diamond.points, { x: 50, y: 50 })).toBe(true)
    // The ray from here runs through the corner (100, 50): still inside, counted once.
    expect(pointInPolygon(diamond.points, { x: 20, y: 50 })).toBe(true)
    expect(pointInPolygon(diamond.points, { x: 5, y: 5 })).toBe(false)
    expect(pointInPolygon(diamond.points, { x: 150, y: 50 })).toBe(false)
    // A bowtie's two triangles (left and right) are inside; the gaps above and below aren't.
    const bowtie = polygon([0, 0], [100, 100], [100, 0], [0, 100])
    if (bowtie.kind !== 'polygon') throw new Error('not a polygon')
    expect(pointInPolygon(bowtie.points, { x: 20, y: 50 })).toBe(true)
    expect(pointInPolygon(bowtie.points, { x: 80, y: 50 })).toBe(true)
    expect(pointInPolygon(bowtie.points, { x: 50, y: 20 })).toBe(false)
  })
})

describe('where an area’s label goes', () => {
  it('sits at the centre of rectangles and circles', () => {
    expect(labelPoint(rectangle(10, 20, 30, 40))).toEqual({ x: 25, y: 40 })
    expect(labelPoint(circle(50, 60, 10))).toEqual({ x: 50, y: 60 })
  })

  it('sits at the centroid of a convex polygon', () => {
    const point = labelPoint(polygon([0, 0], [90, 0], [0, 90]))
    expect(point.x).toBeCloseTo(30)
    expect(point.y).toBeCloseTo(30)
  })

  it('stays inside a U whose centroid lies in its notch', () => {
    const u = polygon([0, 0], [30, 0], [30, 80], [70, 80], [70, 0], [100, 0], [100, 100], [0, 100])
    if (u.kind !== 'polygon') throw new Error('not a polygon')
    const point = labelPoint(u)
    expect(pointInPolygon(u.points, point)).toBe(true)
  })

  it('stays inside a crescent', () => {
    // An arc of a thick ring: its centroid falls in the empty middle.
    const outer = Array.from({ length: 13 }, (_, i) => {
      const angle = Math.PI * (i / 12)
      return [500 + 300 * Math.cos(angle), 400 - 300 * Math.sin(angle)] as [number, number]
    })
    const inner = outer
      .map(([x, y]) => [500 + (x - 500) * 0.7, 400 + (y - 400) * 0.7] as [number, number])
      .reverse()
    const crescent = polygon(...outer, ...inner)
    if (crescent.kind !== 'polygon') throw new Error('not a polygon')
    expect(pointInPolygon(crescent.points, labelPoint(crescent))).toBe(true)
  })

  it('falls back to the middle of the box for a polygon with no area', () => {
    expect(labelPoint(polygon([0, 0], [10, 10], [20, 20]))).toEqual({ x: 10, y: 10 })
  })
})

describe('keeping areas on the image', () => {
  const space = { width: 1000, height: 500 }

  it('pulls a stored shape onto the image', () => {
    expect(clampShape(polygon([-10, 20], [1200, -5], [500, 600]), space)).toEqual(
      polygon([0, 20], [1000, 0], [500, 500]),
    )
    expect(clampShape(rectangle(-10, 450, 100, 100), space)).toEqual(rectangle(0, 450, 90, 50))
    expect(clampShape(circle(980, 250, 50), space)).toEqual(circle(980, 250, 20))
    expect(clampShape(circle(1100, -5, 50), space)).toEqual(circle(1000, 0, 0))
    expect(maxRadius({ x: 100, y: 30 }, space)).toBe(30)
  })

  it('stops a move at every edge of the image, for every kind', () => {
    const shapes = [
      polygon([100, 100], [200, 100], [150, 200]),
      rectangle(100, 100, 100, 100),
      circle(150, 150, 50),
    ]
    for (const shape of shapes) {
      for (const [dx, dy] of [
        [-5000, 0],
        [5000, 0],
        [0, -5000],
        [0, 5000],
      ] as const) {
        const moved = shapeBox(translateShape(shape, dx, dy, space))
        expect(moved.minX).toBeGreaterThanOrEqual(0)
        expect(moved.minY).toBeGreaterThanOrEqual(0)
        expect(moved.maxX).toBeLessThanOrEqual(1000)
        expect(moved.maxY).toBeLessThanOrEqual(500)
        expect(moved.maxX - moved.minX).toBe(100)
        expect(moved.maxY - moved.minY).toBe(100)
      }
      expect(shapeBox(translateShape(shape, -5000, 0, space)).minX).toBe(0)
      expect(shapeBox(translateShape(shape, 0, 5000, space)).maxY).toBe(500)
      expect(translateShape(shape, 10, -20, space)).toEqual(
        translateShape(translateShape(shape, 10, 0, space), 0, -20, space),
      )
    }
  })

  it('moves a shape that sticks out back onto the image', () => {
    expect(translateShape(rectangle(-10, 0, 50, 50), 0, 0, space)).toEqual(rectangle(0, 0, 50, 50))
  })

  it('rounds to whole pixels without leaving the image or repeating a corner', () => {
    expect(roundShape(polygon([0.4, 0.4], [0.2, 0.3], [10.6, 0], [5, 8.5], [0.1, 0.1]), space)).toEqual(
      polygon([0, 0], [11, 0], [5, 9]),
    )
    // Edges round, not sides: 0.5 + 999.5 stays on a 1000 px image.
    expect(roundShape(rectangle(0.5, 0.4, 999.5, 1.2), space)).toEqual(rectangle(1, 0, 999, 2))
    // A centre rounded towards an edge takes the radius with it.
    expect(roundShape(circle(2.5, 250, 2.5), space)).toEqual(circle(3, 250, 3))
    expect(roundShape(circle(997.5, 250, 2.5), space)).toEqual(circle(998, 250, 2))
    for (const shape of [rectangle(0.5, 0.5, 999.5, 499.5), circle(500.5, 250.5, 249.5)]) {
      expect(parseAreaShape(roundShape(shape, space), space)).not.toBeNull()
    }
  })

  it('signs equal shapes alike and different ones apart', () => {
    expect(shapeSignature(polygon([1, 2], [3, 4], [5, 7]))).toBe(
      shapeSignature(polygon([1, 2], [3, 4], [5, 7])),
    )
    expect(shapeSignature(polygon([1, 2], [3, 4], [5, 7]))).not.toBe(
      shapeSignature(polygon([1, 2], [3, 4], [5, 8])),
    )
    expect(shapeSignature(rectangle(1, 2, 3, 4))).not.toBe(shapeSignature(circle(1, 2, 3)))
    expect(shapeSignature(circle(1, 2, 3))).toBe('circle:1,2,3')
  })
})

describe('editing a shape with its handles', () => {
  const space = { width: 1000, height: 500 }
  const triangle = polygon([100, 100], [300, 100], [200, 300]) as PolygonShape

  it('moves, adds and removes a polygon’s corners, on the image', () => {
    expect(moveVertex(triangle, 1, { x: 1200, y: -4 }, space)).toEqual(
      polygon([100, 100], [1000, 0], [200, 300]),
    )
    expect(edgeMidpoint(triangle, 0)).toEqual({ x: 200, y: 100 })
    // The last edge closes the polygon.
    expect(edgeMidpoint(triangle, 2)).toEqual({ x: 150, y: 200 })
    expect(insertVertex(triangle, 1, { x: 200, y: 50 }, space)).toEqual(
      polygon([100, 100], [200, 50], [300, 100], [200, 300]),
    )
    expect(insertVertex(triangle, 3, { x: 50, y: 600 }, space)).toEqual(
      polygon([100, 100], [300, 100], [200, 300], [50, 500]),
    )
    const square = polygon([0, 0], [10, 0], [10, 10], [0, 10]) as PolygonShape
    expect(removeVertex(square, 2)).toEqual(polygon([0, 0], [10, 0], [0, 10]))
  })

  it('never goes past the most corners or below the fewest', () => {
    const full = polygon(...ring(MAX_AREA_POINTS)) as PolygonShape
    expect(insertVertex(full, 0, { x: 1, y: 1 }, space)).toBeNull()
    expect(
      insertVertex(polygon(...ring(MAX_AREA_POINTS - 1)) as PolygonShape, 0, { x: 1, y: 1 }, space),
    ).not.toBeNull()
    expect(removeVertex(triangle, 0)).toBeNull()
  })

  it('drags a rectangle’s corner, the opposite one staying put, and turns it over past it', () => {
    const box = rectangle(100, 100, 200, 100) as RectangleShape
    expect(rectangleCorners(box)).toEqual([
      { x: 100, y: 100 },
      { x: 300, y: 100 },
      { x: 300, y: 200 },
      { x: 100, y: 200 },
    ])
    expect(moveRectCorner(box, 2, { x: 400, y: 250 }, space)).toEqual(rectangle(100, 100, 300, 150))
    expect(moveRectCorner(box, 0, { x: 50, y: 20 }, space)).toEqual(rectangle(50, 20, 250, 180))
    // The bottom-right corner dragged past the top-left one.
    expect(moveRectCorner(box, 2, { x: 40, y: 60 }, space)).toEqual(rectangle(40, 60, 60, 40))
    expect(moveRectCorner(box, 1, { x: 2000, y: -100 }, space)).toEqual(rectangle(100, 0, 900, 200))
  })

  it('changes a circle’s radius only as far as it fits', () => {
    const round = circle(100, 250, 50) as Extract<AreaShape, { kind: 'circle' }>
    expect(withRadius(round, 80, space)).toEqual(circle(100, 250, 80))
    expect(withRadius(round, 400, space)).toEqual(circle(100, 250, 100))
    expect(withRadius(round, -3, space)).toEqual(circle(100, 250, 0))
    expect(radiusHandle(round)).toEqual({ x: 150, y: 250 })
  })
})
