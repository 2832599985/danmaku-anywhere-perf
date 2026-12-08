import { describe, expect, it } from 'vitest'
import { shouldAutoSkipOp } from './useOpEdMarks'

describe('shouldAutoSkipOp', () => {
  it('skips when playing fresh inside OP', () => {
    expect(
      shouldAutoSkipOp({
        skipOpEd: 'auto',
        opEnd: 90,
        currentTime: 2,
        alreadySkipped: false,
        resumedTime: null,
      })
    ).toBe('skip')
  })

  it('suppresses auto-skip when resumed inside [0, opEnd)', () => {
    expect(
      shouldAutoSkipOp({
        skipOpEd: 'auto',
        opEnd: 90,
        currentTime: 45,
        alreadySkipped: false,
        resumedTime: 45,
      })
    ).toBe('suppress')
  })

  it('does not suppress if resumed past opEnd and user manually seeks back', () => {
    expect(
      shouldAutoSkipOp({
        skipOpEd: 'auto',
        opEnd: 90,
        currentTime: 20,
        alreadySkipped: false,
        resumedTime: 180,
      })
    ).toBe('skip')
  })

  it('noops when disabled, already skipped, or outside OP', () => {
    expect(
      shouldAutoSkipOp({
        skipOpEd: 'ask',
        opEnd: 90,
        currentTime: 20,
        alreadySkipped: false,
        resumedTime: null,
      })
    ).toBe('noop')
    expect(
      shouldAutoSkipOp({
        skipOpEd: 'auto',
        opEnd: 90,
        currentTime: 20,
        alreadySkipped: true,
        resumedTime: null,
      })
    ).toBe('noop')
    expect(
      shouldAutoSkipOp({
        skipOpEd: 'auto',
        opEnd: 90,
        currentTime: 0.5,
        alreadySkipped: false,
        resumedTime: null,
      })
    ).toBe('noop')
  })
})
