import { z } from 'zod'

// Zod 4 probes `new Function` to compile fast parsers; the CSP (`script-src 'self'`, no
// 'unsafe-eval') forbids that, so run it in its eval-free mode. Imported first by main.tsx.
z.config({ jitless: true })
