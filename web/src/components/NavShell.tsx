import { useEffect, useState, type ReactNode } from 'react'
import { useI18n } from '../i18n'
import { cx } from '../lib/cx'
import { Button } from './Button'
import { Icon, type IconName } from './Icon'

export interface NavItem {
  id: string
  label: ReactNode
  href: string
  icon?: IconName
}

export interface NavGroup {
  id: string
  label?: ReactNode
  items: NavItem[]
}

export interface NavShellProps {
  brand: ReactNode
  groups: NavGroup[]
  activeId?: string
  /** Right/end side of the top bar (menus, user). */
  topbar?: ReactNode
  /** Sidebar footer (workspace switcher etc.). */
  footer?: ReactNode
  banner?: ReactNode
  children: ReactNode
}

/** App frame: collapsible sidebar on the inline-start side plus a top bar. Fully logical-property based, so RTL needs no extra CSS. */
export function NavShell({ brand, groups, activeId, topbar, footer, banner, children }: NavShellProps) {
  const { t } = useI18n()
  const [open, setOpen] = useState(false)

  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && setOpen(false)
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  }, [open])

  return (
    <div className="sk-shell">
      <aside className={cx('sk-side', open && 'is-open')} aria-label={t('common.menu')}>
        <div className="sk-side__brand">{brand}</div>
        <nav className="sk-side__nav">
          {groups.map((g) => (
            <div key={g.id} className="sk-navgroup">
              {g.label && <div className="sk-navgroup__label">{g.label}</div>}
              <ul>
                {g.items.map((it) => (
                  <li key={it.id}>
                    <a href={it.href} className={cx('sk-navlink', it.id === activeId && 'is-active')} aria-current={it.id === activeId ? 'page' : undefined} onClick={() => setOpen(false)}>
                      {it.icon && <Icon name={it.icon} />}
                      <span>{it.label}</span>
                    </a>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </nav>
        {footer && <div className="sk-side__foot">{footer}</div>}
      </aside>
      {open && <div className="sk-scrim" onClick={() => setOpen(false)} aria-hidden="true" />}
      <div className="sk-main">
        <header className="sk-top">
          <Button variant="ghost" className="sk-top__menu" aria-label={t('common.menu')} aria-expanded={open} onClick={() => setOpen((o) => !o)}>
            <Icon name="menu" size={20} />
          </Button>
          <div className="sk-top__spacer" />
          {topbar}
        </header>
        {banner}
        <main className="sk-content" id="main">
          {children}
        </main>
      </div>
    </div>
  )
}
