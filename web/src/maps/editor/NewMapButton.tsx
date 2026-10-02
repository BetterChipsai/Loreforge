/** "New map" for DMs, on the maps list. Placeholder: the map editor work replaces it. */
export function NewMapButton({ universeId }: { universeId: string }) {
  return <span data-universe-id={universeId} hidden />
}
