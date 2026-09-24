// Runs before first paint (loaded synchronously from <head>) so the page never flashes the wrong theme.
// Keep in sync with src/lib/theme.ts: same storage key, same resolution rules, and the system
// preference still applies when storage is unavailable.
;(function () {
  var preference = null
  try {
    preference = window.localStorage.getItem('lf-theme')
  } catch (_error) {
    preference = null
  }
  var systemDark = window.matchMedia('(prefers-color-scheme: dark)').matches
  var dark = preference === 'dark' || (preference !== 'light' && systemDark)
  document.documentElement.dataset.theme = dark ? 'dark' : 'light'
})()
