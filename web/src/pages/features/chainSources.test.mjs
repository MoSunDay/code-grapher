import assert from 'node:assert/strict'
import test from 'node:test'
import { CHAIN_SCHEMA, parseChainSummary } from './chainSources.ts'

const chain = (overrides = {}) => ({
  schema: CHAIN_SCHEMA,
  module: 'crates/cg-core',
  flows: [],
  ...overrides,
})

test('non-chain JSON returns null', () => {
  assert.equal(parseChainSummary(null), null)
  assert.equal(parseChainSummary([]), null)
  assert.equal(parseChainSummary({ schema: 'other', flows: [] }), null)
  assert.equal(parseChainSummary({ schema: `${CHAIN_SCHEMA} `, flows: [] }), null)
  assert.equal(parseChainSummary({ schema: CHAIN_SCHEMA }), null)
  assert.equal(parseChainSummary({ schema: CHAIN_SCHEMA, flows: 'nope' }), null)
})

test('parses flows with per-source counts in document order', () => {
  const summary = parseChainSummary(
    chain({
      flows: [
        { from: 'a::x', to: 'a::y', kind: 'direct_fn', count: 3, sources: { ast: 2, llm: 1 } },
        { from: 'a::y', to: '(external) z', kind: 'callback', count: 1, sources: { review: 1 } },
      ],
    }),
  )
  assert.deepEqual(summary, {
    module: 'crates/cg-core',
    skipped: 0,
    flows: [
      {
        from: 'a::x',
        to: 'a::y',
        kind: 'direct_fn',
        count: 3,
        sources: [
          { source: 'ast', count: 2 },
          { source: 'llm', count: 1 },
        ],
      },
      {
        from: 'a::y',
        to: '(external) z',
        kind: 'callback',
        count: 1,
        sources: [{ source: 'review', count: 1 }],
      },
    ],
  })
})

test('skips malformed flows without throwing', () => {
  const summary = parseChainSummary(
    chain({
      flows: [
        null,
        'text',
        { from: '', to: 'a::y' },
        { from: 'a::x' },
        { from: 'a::x', to: 'a::y', count: 1, sources: { ast: 1 } },
      ],
    }),
  )
  assert.equal(summary.skipped, 4)
  assert.equal(summary.flows.length, 1)
  assert.equal(summary.flows[0].to, 'a::y')
})

test('degrades invalid sources and counts gracefully', () => {
  const summary = parseChainSummary(
    chain({
      flows: [
        {
          from: 'a',
          to: 'b',
          count: 'x',
          sources: { ast: 'x', llm: -1, review: 0, weird: 2.5, other: 4 },
        },
        { from: 'c', to: 'd' },
        { from: 'e', to: 'f', count: 7, sources: 'not-an-object' },
        { from: 'g', to: 'h', count: 2, sources: null },
      ],
    }),
  )
  assert.deepEqual(
    summary.flows.map((flow) => [flow.count, flow.sources]),
    [
      [4, [{ source: 'other', count: 4 }]],
      [null, []],
      [7, []],
      [2, []],
    ],
  )
})

test('missing module is tolerated', () => {
  assert.deepEqual(parseChainSummary({ schema: CHAIN_SCHEMA, flows: [] }), {
    module: '',
    flows: [],
    skipped: 0,
  })
})

test('prototype-like source keys never throw and stay out of known-source styles', () => {
  const nasty = JSON.parse(
    '{"schema":"code-grapher/understanding/chain/1","flows":[{"from":"a","to":"b","sources":{"__proto__":1,"constructor":2}}]}',
  )
  const summary = parseChainSummary(nasty)
  assert.equal(summary.flows.length, 1)
  assert.deepEqual(summary.flows[0].sources, [
    { source: '__proto__', count: 1 },
    { source: 'constructor', count: 2 },
  ])
})
