import {
  Anchor,
  Bed,
  Beer,
  BookOpen,
  Bridge,
  Castle,
  Church,
  Circle,
  Coins,
  Compass,
  Crown,
  DoorOpen,
  Eye,
  Fish,
  Flag,
  Flame,
  Footprints,
  Gem,
  Ghost,
  Hammer,
  House,
  Key,
  Landmark,
  type LucideIcon,
  MapPin,
  Mountain,
  Pentagon,
  Pickaxe,
  RectangleHorizontal,
  Scroll,
  Shield,
  Ship,
  Skull,
  Sparkles,
  Star,
  Store,
  Swords,
  Tent,
  Trees,
  Waves,
  Wheat,
} from 'lucide-react'

import type { AreaShape, AreaView, PinColor, PinGroupView, PinIcon, PinView } from '@/api/maps'

/** The Lucide icon for each pin icon key (the server's vocabulary, ADR-110). */
export const PIN_ICONS: Record<PinIcon, LucideIcon> = {
  mapPin: MapPin,
  castle: Castle,
  house: House,
  church: Church,
  landmark: Landmark,
  store: Store,
  beer: Beer,
  bed: Bed,
  tent: Tent,
  mountain: Mountain,
  trees: Trees,
  waves: Waves,
  anchor: Anchor,
  ship: Ship,
  bridge: Bridge,
  skull: Skull,
  swords: Swords,
  shield: Shield,
  crown: Crown,
  flag: Flag,
  gem: Gem,
  key: Key,
  scroll: Scroll,
  flame: Flame,
  eye: Eye,
  doorOpen: DoorOpen,
  star: Star,
  sparkles: Sparkles,
  bookOpen: BookOpen,
  hammer: Hammer,
  pickaxe: Pickaxe,
  ghost: Ghost,
  footprints: Footprints,
  compass: Compass,
  wheat: Wheat,
  fish: Fish,
  coins: Coins,
  circle: Circle,
}

export const PIN_ICON_KEYS = Object.keys(PIN_ICONS) as PinIcon[]

export const PIN_COLORS: readonly PinColor[] = [
  'ink',
  'wax',
  'verdigris',
  'ochre',
  'moss',
  'sea',
  'plum',
  'slate',
]

/** The CSS class giving a pin its colour (defined in maps.css for both themes). */
export function pinColorClass(color: PinColor): string {
  return `lf-pin--${color}`
}

/** A pin's icon and colour: its own, else its group's, else the defaults. */
export function pinLook(pin: PinView, group: PinGroupView | undefined): { icon: PinIcon; color: PinColor } {
  return {
    icon: pin.icon ?? group?.icon ?? 'mapPin',
    color: pin.color ?? group?.color ?? 'ink',
  }
}

/** An area's colour: its own, else its group's, else the default (like a pin's, ADR-134). */
export function areaColor(area: Pick<AreaView, 'color'>, group: PinGroupView | undefined): PinColor {
  return area.color ?? group?.color ?? 'ink'
}

/** The icon for each kind of shape, where areas are listed (search, the editor's list). */
export const AREA_SHAPE_ICONS: Record<AreaShape['kind'], LucideIcon> = {
  polygon: Pentagon,
  rectangle: RectangleHorizontal,
  circle: Circle,
}
