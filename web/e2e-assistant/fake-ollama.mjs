// A fake Ollama for the assistant's end-to-end tests (ADR-149): plain Node, no dependencies.
// `POST /api/chat` answers as NDJSON, deterministically, by looking at the messages after the last
// user message:
//   - no tool result yet            -> call `search` with the first word of the question longer than 3 letters
//   - after a `search` result       -> call `get_page` with the first `page:<uuid>` of that result
//                                      (none: answer "I found nothing.")
//   - after a `get_page` result     -> stream "Here is what the wiki says about [[<title>|page:<id>]]." (ADR-160:
//                                      the server makes the mention a link while the viewer can see the page)
// Every tool call comes after a few words of its own ("Let me look in the wiki."), which the chat
// must not keep (ADR-160).
// The DM's chat also offers write tools (ADR-150), driven by keywords:
//   - `reveal <word>`               -> search, get_page, then `set_audience` (all players) for that page; after the
//                                      tool result that says the change waits for the DM, "Waiting for your confirmation."
//   - `edit <word>`                 -> search, get_page, then `update_page` (a new summary); same waiting answer
//   - `make <word> in <universeId>` -> `create_page` (starts DM-only, runs at once), then "Created <word>."
// With the Sourcebooks module on (ADR-154, e2e-rag-assistant):
//   - `rules <name>`                -> `lookup_rules {q: <name>}`, then "Sourcebooks answered."
//   - `rollrules`                   -> `ask_sourcebooks {message: "Roll on road encounters"}`, then the same answer
//   - `roll again` / `roll #N`      -> `ask_sourcebooks` with exactly that message (a card's button), then the same answer
// `GET /__requests` bodies keep the `tools` the server offered, so a spec can prove a player's chat got no write tool.
// A Plothole finder check (ADR-162: the request offers only `report_plot_holes`) gets one call of that tool: a
// contradiction on the focus page when its text holds the word `clashes`, otherwise an empty list.
// A question that is exactly `slow` waits 4 s before the first chunk (so a second asker queues);
// `broken` sends an error line in the middle of an answer. `GET /__requests` returns every request
// body received, so a spec can prove what the model was (and wasn't) given; `DELETE /__requests`
// clears them. Environment: FAKE_OLLAMA_PORT.
import { createServer } from 'node:http'

const port = Number(process.env.FAKE_OLLAMA_PORT ?? 18481)
const SLOW_MS = 4000
const requests = []

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

function lastTurn(messages) {
  const at = messages.map((message) => message.role).lastIndexOf('user')
  return { question: messages[at]?.content ?? '', after: messages.slice(at + 1) }
}

function chunk(response, value) {
  response.write(`${JSON.stringify({ model: 'fake', created_at: new Date().toISOString(), ...value })}\n`)
}

function done(response) {
  chunk(response, { message: { role: 'assistant', content: '' }, done: true, done_reason: 'stop' })
  response.end()
}

/** The words a model writes before a call. */
const NARRATION = 'Let me look in the wiki.'

function toolCall(response, name, args) {
  chunk(response, { message: { role: 'assistant', content: NARRATION }, done: false })
  chunk(response, {
    message: { role: 'assistant', content: '', tool_calls: [{ function: { name, arguments: args } }] },
    done: false,
  })
  done(response)
}

async function say(response, text) {
  const words = text.split(/(?<= )/)
  const size = Math.max(1, Math.ceil(words.length / 5))
  for (let at = 0; at < words.length; at += size) {
    chunk(response, {
      message: { role: 'assistant', content: words.slice(at, at + size).join('') },
      done: false,
    })
    await sleep(40)
  }
  done(response)
}

/** The Plothole finder's answer: one contradiction when the focus page says it clashes. */
function reportPlotHoles(response, prompt) {
  const focus = prompt.split('Pages connected to it')[0] ?? ''
  const title = /^#\s+(.+)$/m.exec(focus)?.[1]?.trim() ?? 'the page'
  const id = /\*\*Id:\*\*\s*`([0-9a-f-]{36})`/.exec(focus)?.[1]
  const plotHoles =
    id && /\bclashes\b/i.test(focus)
      ? [
          {
            kind: 'contradiction',
            title: `Two ages for ${title}`,
            explanation: `[[${title}|page:${id}]] gives two different ages.`,
            pageIds: [id],
          },
        ]
      : []
  chunk(response, {
    message: {
      role: 'assistant',
      content: '',
      tool_calls: [{ function: { name: 'report_plot_holes', arguments: { plotHoles } } }],
    },
    done: false,
  })
  done(response)
}

async function answer(response, body) {
  const { question, after } = lastTurn(body.messages ?? [])
  response.writeHead(200, { 'Content-Type': 'application/x-ndjson' })
  if ((body.tools ?? []).some((tool) => tool.function?.name === 'report_plot_holes')) {
    return reportPlotHoles(response, question)
  }
  if (question.trim() === 'slow') {
    await sleep(SLOW_MS)
    return say(response, 'That took a while.')
  }
  if (question.trim() === 'broken') {
    chunk(response, { message: { role: 'assistant', content: 'Half an ' }, done: false })
    await sleep(50)
    response.write(`${JSON.stringify({ error: 'boom' })}\n`)
    return response.end()
  }
  const rules = /^rules\s+(.+)$/i.exec(question.trim())
  const rolling = /^(rollrules|roll again|roll #\d+)$/i.exec(question.trim())
  if (rules || rolling) {
    const sawResult = [...after].some((message) => message.role === 'tool')
    if (sawResult) return say(response, 'Sourcebooks answered.')
    return rules
      ? toolCall(response, 'lookup_rules', { q: rules[1] })
      : toolCall(response, 'ask_sourcebooks', {
          message: rolling[1].toLowerCase() === 'rollrules' ? 'Roll on road encounters' : question.trim(),
        })
  }
  const make = /^make (\S+) in ([0-9a-f-]{36})\s*$/.exec(question.trim())
  const word = /^(reveal|edit) (\S+)/.exec(question.trim())
  const lastTool = [...after].reverse().find((message) => message.role === 'tool')
  if (make && !lastTool) {
    return toolCall(response, 'create_page', {
      universeId: make[2],
      kind: 'generic',
      title: make[1],
      body: `Made by the assistant: ${make[1]}.`,
    })
  }
  if (make) return say(response, `Created ${make[1]}.`)
  if (lastTool && /DM's confirmation/.test(lastTool.content)) {
    return say(response, 'Waiting for your confirmation.')
  }
  if (word && !lastTool) return toolCall(response, 'search', { query: word[2] })
  if (word && lastTool?.tool_name === 'get_page') {
    const pageId = /([0-9a-f]{8}-[0-9a-f-]{27})/.exec(JSON.stringify(after))?.[1]
    const version = Number(/\*\*Version:\*\*\s*(\d+)/.exec(lastTool.content)?.[1] ?? 1)
    if (!pageId) return say(response, 'I found nothing.')
    return word[1] === 'reveal'
      ? toolCall(response, 'set_audience', {
          target: 'page',
          pageId,
          version,
          audience: { kind: 'allPlayers' },
        })
      : toolCall(response, 'update_page', { pageId, version, summary: 'Edited by the assistant.' })
  }
  if (!lastTool) {
    const word = question.match(/[\p{L}\p{N}']+/gu)?.find((candidate) => candidate.length > 3) ?? question
    return toolCall(response, 'search', { query: word })
  }
  if (lastTool.tool_name === 'search') {
    const id = /page:([0-9a-f-]{36})/.exec(lastTool.content)?.[1]
    if (!id) return say(response, 'I found nothing.')
    return toolCall(response, 'get_page', { pageId: id })
  }
  const title = /^#\s+(.+)$/m.exec(lastTool.content)?.[1]?.trim() ?? 'that page'
  const call = [...after].reverse().find((message) => message.tool_calls?.length)
  const pageId = call?.tool_calls?.[0]?.function?.arguments?.pageId
  return say(response, `Here is what the wiki says about ${pageId ? `[[${title}|page:${pageId}]]` : title}.`)
}

createServer((request, response) => {
  const url = new URL(request.url ?? '/', 'http://localhost')
  if (request.method === 'GET' && url.pathname === '/') {
    response.writeHead(200, { 'Content-Type': 'text/plain' }).end('Ollama is running')
  } else if (request.method === 'GET' && url.pathname === '/api/tags') {
    response
      .writeHead(200, { 'Content-Type': 'application/json' })
      .end(JSON.stringify({ models: [{ name: 'fake' }] }))
  } else if (request.method === 'GET' && url.pathname === '/__requests') {
    response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(requests))
  } else if (request.method === 'DELETE' && url.pathname === '/__requests') {
    requests.length = 0
    response.writeHead(204).end()
  } else if (request.method === 'POST' && url.pathname === '/api/chat') {
    let text = ''
    request.on('data', (part) => (text += part))
    request.on('end', () => {
      let body
      try {
        body = JSON.parse(text)
      } catch {
        response.writeHead(400).end('bad json')
        return
      }
      requests.push(body)
      answer(response, body).catch(() => response.destroy())
    })
  } else {
    response.writeHead(404).end('not found')
  }
}).listen(port, '127.0.0.1', () => console.log(`fake ollama on ${port}`))
