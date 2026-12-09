import { describe, expect, it } from 'vitest'
import type { NavGroup } from '../components'
import { activeNavId } from './nav'
import { parseHash } from './router'

const groups: NavGroup[] = [
  { id: 'home', items: [{ id: 'home', label: 'Home', href: '#/' }] },
  { id: 'crm', items: [{ id: 'crm/deal?deal.kanban', label: 'Board', href: '#/crm/deal' }, { id: 'crm/p/board', label: 'Page', href: '#/crm/p/board' }] },
]

describe('activeNavId', () => {
  it('maps routes to nav ids', () => {
    expect(activeNavId(parseHash('#/'), groups)).toBe('home')
    expect(activeNavId(parseHash('#/crm/p/board'), groups)).toBe('crm/p/board')
    expect(activeNavId(parseHash('#/_/members'), groups)).toBe('_/members')
    expect(activeNavId(parseHash('#/crm/deal'), groups)).toBe('crm/deal?deal.kanban')
    expect(activeNavId(parseHash('#/crm/deal?view=deal.kanban'), groups)).toBe('crm/deal?deal.kanban')
  })
})
