import { describe, expect, it } from 'vitest'
import { href, parseHash } from './router'

describe('router', () => {
  it('parses reports and workspace pages', () => {
    expect(parseHash('#/crm/_reports/by_stage')).toEqual({ kind: 'report', app: 'crm', key: 'by_stage' })
    expect(parseHash('#/_/notifications')).toEqual({ kind: 'workspace', page: 'notifications' })
    expect(parseHash('#/_/members')).toEqual({ kind: 'workspace', page: 'members' })
  })

  it('keeps model and record routes', () => {
    expect(parseHash('#/crm/deal?view=deal.calendar')).toEqual({ kind: 'model', app: 'crm', model: 'deal', view: 'deal.calendar' })
    expect(parseHash('#/crm/deal/new?view=deal.form&close_date=2026-12-08')).toMatchObject({ kind: 'record', id: 'new', view: 'deal.form' })
  })

  it('round-trips the new hrefs', () => {
    expect(parseHash(href.report('crm', 'by stage'))).toEqual({ kind: 'report', app: 'crm', key: 'by stage' })
    expect(parseHash(href.workspace('members'))).toEqual({ kind: 'workspace', page: 'members' })
  })
})
