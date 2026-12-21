// Every language must have every text of the interface, with the same {variables}.
import { createServer } from 'vite'

const server = await createServer({ server: { middlewareMode: true }, appType: 'custom', logLevel: 'error' })
let problems = 0
try {
  const { en, translate } = await server.ssrLoadModule('/src/i18n/index.ts')
  const { LANGS } = await server.ssrLoadModule('@shared/types')
  const variables = (s) => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort().join(',')
  for (const { id } of LANGS) for (const key of Object.keys(en)) {
    const text = translate(id, key)
    if (text !== key && variables(text) === variables(en[key])) continue
    problems++
    console.error(`${id}: ${key} ${text === key ? 'is missing' : 'has different variables'}`)
  }
  console.log(`${LANGS.length} languages, ${Object.keys(en).length} texts, ${problems} problem(s)`)
} finally { await server.close() }
process.exit(problems ? 1 : 0)
