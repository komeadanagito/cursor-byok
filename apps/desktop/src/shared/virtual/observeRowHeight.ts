//! Measures a virtual row immediately and tracks later changes without resizing its observed ancestors mid-cycle.
export function observeRowHeight(node: HTMLElement, measure: () => void) {
  measure()
  // Updating the spacer in the observer itself invalidates the scroll viewport
  // before the same ResizeObserver delivery cycle finishes in WebKit.
  let frame: number | undefined
  const observer = new ResizeObserver(() => {
    if (frame !== undefined) return
    frame = requestAnimationFrame(() => {
      frame = undefined
      measure()
    })
  })
  observer.observe(node)
  return () => {
    observer.disconnect()
    if (frame !== undefined) cancelAnimationFrame(frame)
  }
}
