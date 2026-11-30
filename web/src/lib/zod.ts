import { z } from 'zod'

// Zod 4 probes `new Function` to compile fast parsers; the CSP (`script-src 'self'`, no
// 'unsafe-eval') forbids that, so run it in its eval-free mode. The probe runs when an object schema
// is built, and a bundle chunk runs its modules before the entry's own code: a module-level schema
// in a shared chunk would probe before main.tsx got here. So every module takes `z` from this file
// (ESLint bans importing 'zod' elsewhere), which makes the config run first wherever it is bundled.
z.config({ jitless: true })

export { z }
