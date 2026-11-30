import { act, renderHook } from '@testing-library/react'
import { createElement, type ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'

import type { AreaShape, MapPoint } from '@/api/maps'
import { MAX_AREA_POINTS } from '@/maps/areaGeometry'
import { mapSpace } from '@/maps/mapCoords'

import {
  canClose,
  canFinish,
  type Draft,
  type DrawEvent,
  emptyDraft,
  instructions,
  preview,
  refusalKey,
  type ShapeTool,
  step,
  useDrawing,
} from './drawing'
import { EditorGuardContext, type UnsavedSource } from './unsaved'

// A 2000 × 1000 image.
const space = mapSpace({ width: 2000, height: 1000, nativeZoom: 3 })

function draft(tool: ShapeTool, ...points: [number, number][]): Draft {
  // Frozen, so a step that changed its input would throw.
  return Object.freeze({
    tool,
    points: Object.freeze(points.map(([x, y]) => Object.freeze({ x, y }))) as MapPoint[],
  })
}

function click(x: number, y: number, detail = 1): DrawEvent {
  return { type: 'click', point: { x, y }, detail }
}

const triangle: [number, number][] = [
  [100, 100],
  [300, 100],
  [200, 300],
]

describe('every event in every state', () => {
  // What each event does to each draft: the points it leaves, and whether a shape comes out.
  const states: Record<string, Draft> = {
    'an empty polygon': draft('polygon'),
    'a polygon with 1 corner': draft('polygon', [100, 100]),
    'a polygon with 2 corners': draft('polygon', [100, 100], [300, 100]),
    'a polygon with 3 corners': draft('polygon', ...triangle),
    'an empty rectangle': draft('rectangle'),
    'a rectangle with 1 corner': draft('rectangle', [100, 100]),
    'a rectangle with both corners': draft('rectangle', [100, 100], [300, 200]),
    'an empty circle': draft('circle'),
    'a circle with its centre': draft('circle', [500, 500]),
    'a circle with its centre and edge': draft('circle', [500, 500], [500, 600]),
  }
  const events: Record<string, DrawEvent> = {
    'a click': click(700, 400),
    'a double click': click(700, 400, 2),
    'a triple click': click(700, 400, 3),
    'a click on the first corner': { type: 'closeOnFirst' },
    finish: { type: 'finish' },
    undo: { type: 'undo' },
    cancel: { type: 'cancel' },
  }
  type Outcome = { points: number; shape?: true }
  const expected: Record<string, Record<string, Outcome>> = {
    'an empty polygon': {
      'a click': { points: 1 },
      'a double click': { points: 0 },
      'a triple click': { points: 0 },
      'a click on the first corner': { points: 0 },
      finish: { points: 0 },
      undo: { points: 0 },
      cancel: { points: 0 },
    },
    'a polygon with 1 corner': {
      'a click': { points: 2 },
      'a double click': { points: 1 },
      'a triple click': { points: 1 },
      'a click on the first corner': { points: 1 },
      finish: { points: 1 },
      undo: { points: 0 },
      cancel: { points: 0 },
    },
    'a polygon with 2 corners': {
      'a click': { points: 3 },
      'a double click': { points: 2 },
      'a triple click': { points: 2 },
      'a click on the first corner': { points: 2 },
      finish: { points: 2 },
      undo: { points: 1 },
      cancel: { points: 0 },
    },
    'a polygon with 3 corners': {
      'a click': { points: 4 },
      'a double click': { points: 3, shape: true },
      'a triple click': { points: 3 },
      'a click on the first corner': { points: 3, shape: true },
      finish: { points: 3, shape: true },
      undo: { points: 2 },
      cancel: { points: 0 },
    },
    'an empty rectangle': {
      'a click': { points: 1 },
      'a double click': { points: 0 },
      'a triple click': { points: 0 },
      'a click on the first corner': { points: 0 },
      finish: { points: 0 },
      undo: { points: 0 },
      cancel: { points: 0 },
    },
    'a rectangle with 1 corner': {
      'a click': { points: 2, shape: true },
      'a double click': { points: 1 },
      'a triple click': { points: 1 },
      'a click on the first corner': { points: 1 },
      finish: { points: 1 },
      undo: { points: 0 },
      cancel: { points: 0 },
    },
    'a rectangle with both corners': {
      'a click': { points: 2, shape: true },
      'a double click': { points: 2 },
      'a triple click': { points: 2 },
      'a click on the first corner': { points: 2 },
      finish: { points: 2, shape: true },
      undo: { points: 1 },
      cancel: { points: 0 },
    },
    'an empty circle': {
      'a click': { points: 1 },
      'a double click': { points: 0 },
      'a triple click': { points: 0 },
      'a click on the first corner': { points: 0 },
      finish: { points: 0 },
      undo: { points: 0 },
      cancel: { points: 0 },
    },
    'a circle with its centre': {
      'a click': { points: 2, shape: true },
      'a double click': { points: 1 },
      'a triple click': { points: 1 },
      'a click on the first corner': { points: 1 },
      finish: { points: 1 },
      undo: { points: 0 },
      cancel: { points: 0 },
    },
    'a circle with its centre and edge': {
      'a click': { points: 2, shape: true },
      'a double click': { points: 2 },
      'a triple click': { points: 2 },
      'a click on the first corner': { points: 2 },
      finish: { points: 2, shape: true },
      undo: { points: 1 },
      cancel: { points: 0 },
    },
  }

  for (const [stateName, state] of Object.entries(states)) {
    for (const [eventName, event] of Object.entries(events)) {
      const outcome = expected[stateName]?.[eventName]
      it(`${eventName} on ${stateName}: ${outcome?.points ?? '?'} points${outcome?.shape ? ', a shape' : ''}`, () => {
        const result = step(state, event, space)
        expect(result.draft.points).toHaveLength(outcome?.points ?? -1)
        expect(result.draft.tool).toBe(state.tool)
        expect(result.shape !== undefined).toBe(outcome?.shape ?? false)
        expect(result.refused).toBeUndefined()
        // Nothing changed: the very same draft.
        if (result.draft.points.length === state.points.length && !result.shape) {
          expect(result.draft).toBe(state)
        }
      })
    }
  }
})

describe('polygons', () => {
  it('adds corners, pulled onto the image and rounded, and drops repeats in a row', () => {
    let current = draft('polygon')
    for (const event of [click(10.4, 20.6), click(10.2, 21.4), click(-5, 1003.6), click(2400, 500)]) {
      current = step(current, event, space).draft
    }
    expect(current.points).toEqual([
      { x: 10, y: 21 },
      { x: 0, y: 1000 },
      { x: 2000, y: 500 },
    ])
  })

  it('takes a click with no count (from a script or the keyboard) as one click', () => {
    expect(step(draft('polygon'), click(5, 5, 0), space).draft.points).toEqual([{ x: 5, y: 5 }])
  })

  it('finishes on the second click of a double click without adding a corner', () => {
    const three = draft('polygon', ...triangle)
    const result = step(three, click(250, 280, 2), space)
    expect(result.draft).toBe(three)
    expect(result.shape).toEqual({
      kind: 'polygon',
      points: [
        { x: 100, y: 100 },
        { x: 300, y: 100 },
        { x: 200, y: 300 },
      ],
    })
  })

  it('closes when a point lands back on the first corner, and only then', () => {
    const three = draft('polygon', ...triangle)
    expect(step(three, click(100.3, 99.8), space).shape?.kind).toBe('polygon')
    // With two corners there is nothing to close yet: a corner is already there, which is said.
    const two = draft('polygon', [100, 100], [300, 100])
    expect(step(two, click(100, 100), space)).toEqual({ draft: two, refused: 'same' })
  })

  it('says a corner is already where a point lands again (Space twice, the map not moved)', () => {
    const one = draft('polygon', [100, 100])
    expect(step(one, click(100.2, 99.9), space)).toEqual({ draft: one, refused: 'same' })
    const three = draft('polygon', ...triangle)
    expect(step(three, click(200, 300), space)).toEqual({ draft: three, refused: 'same' })
  })

  it('refuses to finish when every corner lies on one line', () => {
    const line = draft('polygon', [0, 0], [10, 10], [20, 20], [5, 5])
    for (const event of [{ type: 'finish' }, { type: 'closeOnFirst' }, click(1, 1, 2)] as DrawEvent[]) {
      const result = step(line, event, space)
      expect(result).toEqual({ draft: line, refused: 'degenerate' })
      expect(result.draft).toBe(line)
    }
  })

  it('may cross itself', () => {
    const bowtie = draft('polygon', [0, 0], [100, 100], [100, 0], [0, 100])
    expect(step(bowtie, { type: 'finish' }, space).shape?.kind).toBe('polygon')
  })

  it(`refuses a corner past ${MAX_AREA_POINTS}, and still finishes`, () => {
    const corners = Array.from({ length: MAX_AREA_POINTS }, (_, index): [number, number] => [
      index,
      index % 2 === 0 ? 0 : 10,
    ])
    const full = draft('polygon', ...corners)
    expect(step(full, click(1500, 900), space)).toEqual({ draft: full, refused: 'tooMany' })
    // A repeat of the last corner is no new corner: that is what is said.
    expect(step(full, click(499, 10), space)).toEqual({ draft: full, refused: 'same' })
    const shape = step(full, { type: 'finish' }, space).shape
    expect(shape?.kind === 'polygon' && shape.points).toHaveLength(MAX_AREA_POINTS)
  })

  it('removes the last corner, and drops them all on cancel', () => {
    const three = draft('polygon', ...triangle)
    expect(step(three, { type: 'undo' }, space).draft.points).toEqual([
      { x: 100, y: 100 },
      { x: 300, y: 100 },
    ])
    expect(step(three, { type: 'cancel' }, space).draft).toEqual(emptyDraft('polygon'))
  })
})

describe('rectangles', () => {
  it('is finished by the opposite corner, whichever corner came first', () => {
    const first = step(draft('rectangle'), click(300.4, 200.6), space).draft
    const result = step(first, click(100, 50), space)
    expect(result.shape).toEqual({ kind: 'rectangle', x: 100, y: 50, width: 200, height: 151 })
    // The draft stays until the area is created.
    expect(result.draft.points).toEqual([
      { x: 300, y: 201 },
      { x: 100, y: 50 },
    ])
  })

  it('refuses a second corner level with the first, or straight above or below it', () => {
    const first = draft('rectangle', [100, 50])
    expect(step(first, click(100, 300), space)).toEqual({ draft: first, refused: 'flat' })
    expect(step(first, click(400, 50.2), space)).toEqual({ draft: first, refused: 'flat' })
    expect(step(first, click(100, 50), space)).toEqual({ draft: first, refused: 'flat' })
  })

  it('pulls a corner past the image’s edge onto it', () => {
    const first = draft('rectangle', [1990, 990])
    expect(step(first, click(2100, 1100), space).shape).toEqual({
      kind: 'rectangle',
      x: 1990,
      y: 990,
      width: 10,
      height: 10,
    })
  })

  it('takes a new opposite corner, or the same again, after its area wasn’t created', () => {
    const done = draft('rectangle', [100, 100], [300, 200])
    expect(step(done, click(400, 150), space).shape).toEqual({
      kind: 'rectangle',
      x: 100,
      y: 100,
      width: 300,
      height: 50,
    })
    expect(step(done, { type: 'finish' }, space)).toEqual({
      draft: done,
      shape: { kind: 'rectangle', x: 100, y: 100, width: 200, height: 100 },
    })
  })
})

describe('circles', () => {
  it('is finished by a point on its edge', () => {
    const centre = step(draft('circle'), click(1000.4, 499.6), space).draft
    expect(step(centre, click(1030, 540), space).shape).toEqual({
      kind: 'circle',
      x: 1000,
      y: 500,
      radius: 50,
    })
  })

  it('stays on the image near an edge', () => {
    expect(step(draft('circle', [10, 500]), click(200, 500), space).shape).toEqual({
      kind: 'circle',
      x: 10,
      y: 500,
      radius: 10,
    })
    // On the edge itself there is no room: no circle.
    const onEdge = draft('circle', [0, 500])
    expect(step(onEdge, click(200, 500), space)).toEqual({ draft: onEdge, refused: 'flat' })
  })

  it('refuses an edge too close to the centre to make a circle', () => {
    const centre = draft('circle', [500, 500])
    expect(step(centre, click(500.2, 500.3), space)).toEqual({ draft: centre, refused: 'flat' })
  })
})

describe('finishing and closing', () => {
  it('can finish a polygon from 3 corners, a rectangle or circle with both points', () => {
    expect(canFinish(draft('polygon', [1, 1], [2, 2]))).toBe(false)
    expect(canFinish(draft('polygon', ...triangle))).toBe(true)
    expect(canFinish(draft('rectangle', [1, 1]))).toBe(false)
    expect(canFinish(draft('rectangle', [1, 1], [5, 5]))).toBe(true)
    expect(canFinish(draft('circle', [9, 9], [9, 12]))).toBe(true)
  })

  it('closes only a polygon of 3 corners or more by its first corner', () => {
    expect(canClose(draft('polygon', [1, 1], [2, 2]))).toBe(false)
    expect(canClose(draft('polygon', ...triangle))).toBe(true)
    expect(canClose(draft('rectangle', [1, 1], [5, 5]))).toBe(false)
  })
})

describe('the preview', () => {
  const shape = (result: { shape?: AreaShape }) => result.shape

  it('draws nothing before the first point', () => {
    for (const tool of ['polygon', 'rectangle', 'circle'] as const) {
      expect(preview(draft(tool), { x: 5, y: 5 }, space)).toEqual({})
    }
  })

  it('draws a polygon’s first edge as a line, then the polygon with the pointer as its next corner', () => {
    const one = draft('polygon', [100, 100])
    expect(preview(one, null, space)).toEqual({})
    expect(preview(one, { x: 200.4, y: 150 }, space)).toEqual({
      edges: [
        { x: 100, y: 100 },
        { x: 200, y: 150 },
      ],
    })
    const two = draft('polygon', [100, 100], [300, 100])
    expect(preview(two, null, space)).toEqual({ edges: two.points })
    expect(shape(preview(two, { x: 200, y: 300 }, space))).toEqual({
      kind: 'polygon',
      points: [...two.points, { x: 200, y: 300 }],
    })
    // The pointer on the last corner adds nothing; off the image it is pulled onto it.
    expect(preview(two, { x: 300, y: 100 }, space)).toEqual({ edges: two.points })
    expect(shape(preview(two, { x: 2500, y: -40 }, space))).toEqual({
      kind: 'polygon',
      points: [...two.points, { x: 2000, y: 0 }],
    })
    const three = draft('polygon', ...triangle)
    expect(shape(preview(three, null, space))).toEqual({ kind: 'polygon', points: three.points })
  })

  it('draws a rectangle from its corner to the pointer, or to its second corner', () => {
    expect(shape(preview(draft('rectangle', [300, 200]), { x: 100, y: 50 }, space))).toEqual({
      kind: 'rectangle',
      x: 100,
      y: 50,
      width: 200,
      height: 150,
    })
    expect(preview(draft('rectangle', [300, 200]), null, space)).toEqual({})
    expect(shape(preview(draft('rectangle', [0, 0], [10, 20]), { x: 900, y: 900 }, space))).toEqual({
      kind: 'rectangle',
      x: 0,
      y: 0,
      width: 10,
      height: 20,
    })
  })

  it('draws a circle out to the pointer, no larger than fits', () => {
    expect(shape(preview(draft('circle', [1000, 500]), { x: 1000, y: 560 }, space))).toEqual({
      kind: 'circle',
      x: 1000,
      y: 500,
      radius: 60,
    })
    expect(shape(preview(draft('circle', [1000, 100]), { x: 1000, y: 900 }, space))).toEqual({
      kind: 'circle',
      x: 1000,
      y: 100,
      radius: 100,
    })
  })
})

describe('refusals', () => {
  it('say what went wrong for each tool', () => {
    expect(refusalKey('tooMany', 'polygon')).toBe('drawing.tooMany')
    expect(refusalKey('degenerate', 'polygon')).toBe('drawing.degenerate')
    expect(refusalKey('flat', 'rectangle')).toBe('drawing.flatRectangle')
    expect(refusalKey('flat', 'circle')).toBe('drawing.flatCircle')
  })
})

describe('instructions', () => {
  it('says what to do next for each tool', () => {
    expect(instructions(draft('polygon'))).toEqual({ key: 'drawing.polygonStart' })
    expect(instructions(draft('polygon', [1, 1]))).toEqual({
      key: 'drawing.polygonNext',
      values: { count: 1 },
    })
    expect(instructions(draft('polygon', [1, 1], [5, 1]))).toEqual({
      key: 'drawing.polygonNext',
      values: { count: 2 },
    })
    expect(instructions(draft('polygon', ...triangle, [50, 50]))).toEqual({
      key: 'drawing.polygonReady',
      values: { corners: 4 },
    })
    expect(instructions(draft('rectangle'))).toEqual({ key: 'drawing.rectangleStart' })
    expect(instructions(draft('rectangle', [1, 1]))).toEqual({ key: 'drawing.rectangleEnd' })
    expect(instructions(draft('rectangle', [1, 1], [9, 9]))).toEqual({ key: 'drawing.rectangleEnd' })
    expect(instructions(draft('circle'))).toEqual({ key: 'drawing.circleStart' })
    expect(instructions(draft('circle', [9, 9]))).toEqual({ key: 'drawing.circleEnd' })
  })
})

describe('useDrawing', () => {
  /** A create the test answers. */
  function creates() {
    const answers: ((created: boolean) => void)[] = []
    const onShape = vi.fn<(shape: AreaShape) => Promise<boolean>>(
      () => new Promise<boolean>((resolve) => answers.push(resolve)),
    )
    const answer = async (created: boolean) => {
      await act(async () => {
        answers.shift()?.(created)
        await Promise.resolve()
      })
    }
    return { onShape, answer }
  }

  it('starts with the pin tool and no draft, and drops the draft on a change of tool', () => {
    const { onShape } = creates()
    const { result } = renderHook(() => useDrawing({ space, onShape }))
    expect(result.current).toMatchObject({ tool: 'pin', draft: null, busy: false, refusal: null })
    act(() => result.current.choose('polygon'))
    expect(result.current).toMatchObject({ tool: 'polygon', draft: emptyDraft('polygon') })
    act(() => result.current.dispatch(click(5, 5)))
    expect(result.current.draft?.points).toHaveLength(1)
    act(() => result.current.choose('circle'))
    expect(result.current.draft).toEqual(emptyDraft('circle'))
    act(() => result.current.choose('pin'))
    expect(result.current).toMatchObject({ tool: 'pin', draft: null })
  })

  it('ignores events with the pin tool, and while the map has no image', () => {
    const { onShape } = creates()
    const initialProps: { area: typeof space | null } = { area: space }
    const { result, rerender } = renderHook(({ area }) => useDrawing({ space: area, onShape }), {
      initialProps,
    })
    act(() => result.current.dispatch(click(5, 5)))
    expect(result.current.draft).toBeNull()
    rerender({ area: null })
    act(() => result.current.choose('polygon'))
    act(() => result.current.dispatch(click(5, 5)))
    expect(result.current.draft?.points).toEqual([])
  })

  it('creates a finished shape, then goes back to the pin tool', async () => {
    const { onShape, answer } = creates()
    const { result } = renderHook(() => useDrawing({ space, onShape }))
    act(() => result.current.choose('rectangle'))
    act(() => result.current.dispatch(click(100, 100)))
    act(() => result.current.dispatch(click(300, 200)))
    expect(onShape).toHaveBeenCalledExactlyOnceWith({
      kind: 'rectangle',
      x: 100,
      y: 100,
      width: 200,
      height: 100,
    })
    expect(result.current).toMatchObject({ tool: 'rectangle', busy: true })
    // Meanwhile the draft takes nothing else.
    act(() => result.current.dispatch(click(600, 600)))
    act(() => result.current.dispatch({ type: 'undo' }))
    expect(result.current.draft?.points).toEqual([
      { x: 100, y: 100 },
      { x: 300, y: 200 },
    ])
    expect(onShape).toHaveBeenCalledTimes(1)
    await answer(true)
    expect(result.current).toMatchObject({ tool: 'pin', draft: null, busy: false })
  })

  it('keeps the draft when the area isn’t created, to try again', async () => {
    const { onShape, answer } = creates()
    const { result } = renderHook(() => useDrawing({ space, onShape }))
    act(() => result.current.choose('polygon'))
    for (const [x, y] of triangle) act(() => result.current.dispatch(click(x, y)))
    act(() => result.current.dispatch({ type: 'finish' }))
    await answer(false)
    expect(result.current).toMatchObject({ tool: 'polygon', busy: false })
    expect(result.current.draft?.points).toHaveLength(3)
    act(() => result.current.dispatch({ type: 'finish' }))
    expect(onShape).toHaveBeenCalledTimes(2)
    await answer(true)
    expect(result.current.tool).toBe('pin')
  })

  it('takes a create that throws as one that failed', async () => {
    const onShape = vi.fn(() => Promise.reject(new Error('down')))
    const { result } = renderHook(() => useDrawing({ space, onShape }))
    act(() => result.current.choose('circle'))
    act(() => result.current.dispatch(click(500, 500)))
    await act(async () => {
      result.current.dispatch(click(500, 600))
      await Promise.resolve()
    })
    expect(result.current).toMatchObject({ tool: 'circle', busy: false })
    expect(result.current.draft?.points).toHaveLength(2)
  })

  it('goes back to the pin tool once a shape dropped meanwhile (another floor) is created all the same', async () => {
    const { onShape, answer } = creates()
    const { result } = renderHook(() => useDrawing({ space, onShape }))
    act(() => result.current.choose('rectangle'))
    act(() => result.current.dispatch(click(100, 100)))
    act(() => result.current.dispatch(click(300, 200)))
    act(() => result.current.dispatch({ type: 'cancel' }))
    expect(result.current).toMatchObject({ tool: 'rectangle', draft: emptyDraft('rectangle'), busy: false })
    // The area is there: it is edited with the pin tool.
    await answer(true)
    expect(result.current).toMatchObject({ tool: 'pin', draft: null })
  })

  it('keeps a shape begun meanwhile when the one before is created, and a refused one changes nothing', async () => {
    const { onShape, answer } = creates()
    const { result } = renderHook(() => useDrawing({ space, onShape }))
    act(() => result.current.choose('rectangle'))
    act(() => result.current.dispatch(click(100, 100)))
    act(() => result.current.dispatch(click(300, 200)))
    act(() => result.current.choose('polygon'))
    act(() => result.current.dispatch(click(500, 500)))
    await answer(true)
    expect(result.current).toMatchObject({ tool: 'polygon', draft: { points: [{ x: 500, y: 500 }] } })

    act(() => result.current.choose('circle'))
    act(() => result.current.dispatch(click(500, 500)))
    act(() => result.current.dispatch(click(500, 600)))
    act(() => result.current.dispatch({ type: 'cancel' }))
    await answer(false)
    expect(result.current).toMatchObject({ tool: 'circle', draft: emptyDraft('circle') })
  })

  it('goes back to the pin tool only when no points are set', () => {
    const { onShape } = creates()
    const { result } = renderHook(() => useDrawing({ space, onShape }))
    act(() => result.current.choose('polygon'))
    act(() => result.current.dispatch(click(5, 5)))
    act(() => result.current.toPin())
    expect(result.current).toMatchObject({ tool: 'polygon', draft: { points: [{ x: 5, y: 5 }] } })
    act(() => result.current.dispatch({ type: 'cancel' }))
    act(() => result.current.toPin())
    expect(result.current).toMatchObject({ tool: 'pin', draft: null })
  })

  it('says why a step changed nothing, until the next one', () => {
    const { onShape } = creates()
    const { result } = renderHook(() => useDrawing({ space, onShape }))
    act(() => result.current.choose('polygon'))
    for (const [x, y] of [
      [0, 0],
      [10, 10],
      [20, 20],
    ]) {
      act(() => result.current.dispatch(click(x ?? 0, y ?? 0)))
    }
    act(() => result.current.dispatch({ type: 'finish' }))
    expect(result.current).toMatchObject({ refusal: 'degenerate', refusals: 1 })
    expect(onShape).not.toHaveBeenCalled()
    // The same refusal again counts again, so it is said again.
    act(() => result.current.dispatch({ type: 'finish' }))
    expect(result.current).toMatchObject({ refusal: 'degenerate', refusals: 2 })
    act(() => result.current.dispatch(click(0, 50)))
    expect(result.current).toMatchObject({ refusal: null, refusals: 2 })
  })

  it('counts a draft with points as unsaved, and lets leaving wait for a create', async () => {
    const sources: UnsavedSource[] = []
    const guard = {
      register: (source: UnsavedSource) => {
        sources.push(source)
        return () => undefined
      },
      leave: (go: () => void) => go(),
    }
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(EditorGuardContext, { value: guard }, children)
    const { onShape, answer } = creates()
    const { result } = renderHook(() => useDrawing({ space, onShape }), { wrapper })
    const [source] = sources
    if (!source) throw new Error('not registered')
    act(() => result.current.choose('circle'))
    expect(source.unsaved()).toBe(false)
    act(() => result.current.dispatch(click(500, 500)))
    expect(source.unsaved()).toBe(true)
    act(() => result.current.dispatch(click(500, 600)))
    let settled = false
    void source.settled?.().then(() => (settled = true))
    await act(async () => {
      await Promise.resolve()
    })
    expect(settled).toBe(false)
    await answer(true)
    await act(async () => {
      await Promise.resolve()
    })
    expect(settled).toBe(true)
    expect(source.unsaved()).toBe(false)
  })
})
