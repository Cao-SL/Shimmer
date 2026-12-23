// 基础组件：按钮、图标按钮、分段选择、开关、下拉选择、星级、旗标、可折叠分组、页签、菜单、对话框、提示条、空状态。
// 样式在 styles/controls.css，只用设计 token。所有可操作的东西都能用键盘操作，焦点可见（V5）。
import {
  type ButtonHTMLAttributes,
  type KeyboardEvent,
  type ReactNode,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from 'react'
import type { PhotoFlag } from '../contract/project.ts'
import { clickFlag } from '../model/grid.ts'
import { Icon } from './icons.tsx'
import { useT } from './context.tsx'

const cx = (...names: (string | false | null | undefined)[]) => names.filter(Boolean).join(' ')

// ---------- 按钮 ----------

export type ButtonVariant = 'primary' | 'secondary' | 'ghost' | 'danger'

export function Button({
  variant = 'secondary',
  size = 'md',
  icon,
  busy,
  className,
  children,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: ButtonVariant; size?: 'md' | 'lg'; icon?: ReactNode; busy?: boolean }) {
  return (
    <button type="button" className={cx('btn', `btn-${variant}`, size === 'lg' && 'btn-lg', className)} aria-busy={busy || undefined} {...rest}>
      {busy ? <Icon.spinner className="spin" /> : icon}
      {children !== undefined && <span className="btn-text">{children}</span>}
    </button>
  )
}

export function IconButton({
  label,
  shortcut,
  pressed,
  className,
  children,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { label: string; shortcut?: string; pressed?: boolean }) {
  return (
    <button
      type="button"
      className={cx('icon-btn', pressed && 'is-pressed', className)}
      aria-label={label}
      aria-pressed={pressed}
      title={shortcut ? `${label} (${shortcut})` : label}
      {...rest}
    >
      {children}
    </button>
  )
}

// ---------- 分段选择（单选） ----------

export interface Option<T extends string> {
  readonly value: T
  readonly label: string
  readonly icon?: ReactNode
  /** 选项文字的语言和界面不同时写上（例如语言选择里的 English） */
  readonly lang?: string
  /** 现在不能选（分段选择用） */
  readonly disabled?: boolean
}

/** 方向键在一组单选里移动（radiogroup、tablist 共用） */
function rovingKey<T>(e: KeyboardEvent, values: readonly T[], current: T, select: (v: T) => void, vertical = false) {
  const i = values.indexOf(current)
  const prev = vertical ? 'ArrowUp' : 'ArrowLeft'
  const next = vertical ? 'ArrowDown' : 'ArrowRight'
  let j = -1
  if (e.key === prev) j = (i - 1 + values.length) % values.length
  else if (e.key === next) j = (i + 1) % values.length
  else if (e.key === 'Home') j = 0
  else if (e.key === 'End') j = values.length - 1
  if (j < 0) return
  e.preventDefault()
  e.stopPropagation()
  select(values[j]!)
  const group = e.currentTarget as HTMLElement
  requestAnimationFrame(() => (group.querySelector('[tabindex="0"]') as HTMLElement | null)?.focus())
}

export function Segmented<T extends string>({
  label,
  value,
  options,
  onChange,
  iconOnly,
}: {
  label: string
  value: T
  options: readonly Option<T>[]
  onChange: (v: T) => void
  iconOnly?: boolean
}) {
  return (
    <div
      role="radiogroup"
      aria-label={label}
      className="seg"
      onKeyDown={(e) =>
        rovingKey(
          e,
          options.filter((o) => !o.disabled).map((o) => o.value),
          value,
          onChange,
        )
      }
    >
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          role="radio"
          aria-checked={o.value === value}
          tabIndex={o.value === value ? 0 : -1}
          className={cx('seg-item', o.value === value && 'is-on')}
          aria-label={iconOnly ? o.label : undefined}
          title={iconOnly ? o.label : undefined}
          disabled={o.disabled}
          onClick={() => onChange(o.value)}
        >
          {o.icon}
          {!iconOnly && <span>{o.label}</span>}
        </button>
      ))}
    </div>
  )
}

// ---------- 页签 ----------

export function Tabs<T extends string>({
  label,
  value,
  tabs,
  onChange,
  idPrefix,
}: {
  label: string
  value: T
  tabs: readonly Option<T>[]
  onChange: (v: T) => void
  idPrefix: string
}) {
  return (
    <div
      role="tablist"
      aria-label={label}
      className="seg tabs"
      onKeyDown={(e) =>
        rovingKey(
          e,
          tabs.map((o) => o.value),
          value,
          onChange,
        )
      }
    >
      {tabs.map((o) => (
        <button
          key={o.value}
          type="button"
          role="tab"
          id={`${idPrefix}-tab-${o.value}`}
          aria-selected={o.value === value}
          aria-controls={`${idPrefix}-panel-${o.value}`}
          tabIndex={o.value === value ? 0 : -1}
          className={cx('seg-item', o.value === value && 'is-on')}
          onClick={() => onChange(o.value)}
        >
          {o.icon}
          <span>{o.label}</span>
        </button>
      ))}
    </div>
  )
}

// ---------- 开关、下拉 ----------

export function Switch({ checked, onChange, label, disabled }: { checked: boolean; onChange: (v: boolean) => void; label: string; disabled?: boolean }) {
  return (
    <button type="button" role="switch" aria-checked={checked} aria-label={label} className="switch" disabled={disabled} onClick={() => onChange(!checked)}>
      <span className="switch-knob" />
    </button>
  )
}

export function Select<T extends string>({
  label,
  value,
  options,
  onChange,
  disabled,
  hideLabel = true,
}: {
  label: string
  value: T
  options: readonly Option<T>[]
  onChange: (v: T) => void
  disabled?: boolean
  hideLabel?: boolean
}) {
  const id = useId()
  return (
    <span className="select-wrap">
      <label htmlFor={id} className={hideLabel ? 'sr-only' : 'select-label'}>
        {label}
      </label>
      <select id={id} className="select" value={value} disabled={disabled} onChange={(e) => onChange(e.currentTarget.value as T)}>
        {options.map((o) => (
          <option key={o.value} value={o.value} lang={o.lang}>
            {o.label}
          </option>
        ))}
      </select>
      <Icon.chevronDown className="select-chevron" />
    </span>
  )
}

// ---------- 星级、旗标 ----------

/**
 * 星级 0～5。interactive 为 false 时只显示；在网格单元格里 tabIndex 为 -1，键盘用数字键打分（不让 Tab 走 6 次）。
 * 点当前的星级把它清零。
 */
export function Stars({ value, onChange, focusable = true, compact }: { value: number; onChange?: (v: number) => void; focusable?: boolean; compact?: boolean }) {
  const t = useT()
  if (!onChange) {
    return (
      <span className={cx('stars', compact && 'stars-compact')} role="img" aria-label={t('rating.label', { n: value })}>
        {[1, 2, 3, 4, 5].map((n) => (
          <Icon.star key={n} className={n <= value ? 'star is-on' : 'star'} />
        ))}
      </span>
    )
  }
  return (
    <span
      className={cx('stars', compact && 'stars-compact')}
      role="radiogroup"
      aria-label={t('rating.group')}
      onKeyDown={(e) => {
        if (!focusable) return
        const n = /^[0-5]$/.test(e.key) ? Number(e.key) : e.key === 'ArrowRight' ? Math.min(5, value + 1) : e.key === 'ArrowLeft' ? Math.max(0, value - 1) : -1
        if (n >= 0) {
          e.preventDefault()
          e.stopPropagation()
          onChange(n)
        }
      }}
    >
      {[1, 2, 3, 4, 5].map((n) => (
        <button
          key={n}
          type="button"
          role="radio"
          aria-checked={value === n}
          aria-label={t('rating.label', { n })}
          title={t('rating.label', { n })}
          tabIndex={focusable && (value === n || (value === 0 && n === 1)) ? 0 : -1}
          className="star-btn"
          onClick={(e) => {
            e.stopPropagation()
            onChange(value === n ? 0 : n)
          }}
        >
          <Icon.star className={n <= value ? 'star is-on' : 'star'} />
        </button>
      ))}
    </span>
  )
}

export function FlagView({ flag }: { flag: PhotoFlag }) {
  const t = useT()
  if (flag === 'none') return null
  return flag === 'pick' ? (
    <span className="flag is-pick" role="img" aria-label={t('flag.pick')} title={t('flag.pick')}>
      <Icon.flag />
    </span>
  ) : (
    <span className="flag is-reject" role="img" aria-label={t('flag.reject')} title={t('flag.reject')}>
      <Icon.reject />
    </span>
  )
}

/** 网格格子里的旗标：显示和 FlagView 一样，点一下标为留用，标过的去掉。不进 Tab 顺序，键盘用 P、X、U */
export function FlagToggle({ flag, onChange }: { flag: PhotoFlag; onChange: (f: PhotoFlag) => void }) {
  const t = useT()
  const label = flag === 'none' ? t('shortcut.flagPick') : `${t(flag === 'pick' ? 'flag.pick' : 'flag.reject')} · ${t('shortcut.flagNone')}`
  return (
    <button type="button" tabIndex={-1} className={cx('flag', 'flag-toggle', flag !== 'none' && `is-${flag}`)} aria-label={label} title={label} onClick={() => onChange(clickFlag(flag))}>
      {flag === 'reject' ? <Icon.reject /> : <Icon.flag />}
    </button>
  )
}

export function FlagButtons({ flag, onChange, focusable = true }: { flag: PhotoFlag; onChange: (f: PhotoFlag) => void; focusable?: boolean }) {
  const t = useT()
  const toggle = (f: PhotoFlag) => onChange(flag === f ? 'none' : f)
  return (
    <span className="flag-buttons">
      <IconButton
        label={t('flag.pick')}
        shortcut="P"
        pressed={flag === 'pick'}
        className={cx('flag-btn', flag === 'pick' && 'is-pick')}
        tabIndex={focusable ? 0 : -1}
        onClick={(e) => {
          e.stopPropagation()
          toggle('pick')
        }}
      >
        <Icon.flag />
      </IconButton>
      <IconButton
        label={t('flag.reject')}
        shortcut="X"
        pressed={flag === 'reject'}
        className={cx('flag-btn', flag === 'reject' && 'is-reject')}
        tabIndex={focusable ? 0 : -1}
        onClick={(e) => {
          e.stopPropagation()
          toggle('reject')
        }}
      >
        <Icon.reject />
      </IconButton>
    </span>
  )
}

// ---------- 可折叠分组 ----------

export function Group({
  title,
  open,
  onToggle,
  actions,
  children,
  modified,
}: {
  title: string
  open: boolean
  onToggle: () => void
  actions?: ReactNode
  children: ReactNode
  modified?: boolean
}) {
  const id = useId()
  return (
    <section className={cx('group', open && 'is-open')}>
      <div className="group-head">
        <button type="button" className="group-toggle" aria-expanded={open} aria-controls={id} onClick={onToggle}>
          <Icon.chevronRight className="group-chevron" />
          <span className="group-title">{title}</span>
          {modified && <span className="dot" aria-hidden="true" />}
        </button>
        {actions}
      </div>
      <div id={id} className="group-body" hidden={!open}>
        {children}
      </div>
    </section>
  )
}

// ---------- 菜单 ----------

export interface MenuItem {
  readonly id: string
  readonly label: string
  readonly icon?: ReactNode
  readonly checked?: boolean
  readonly disabled?: boolean
  readonly separatorBefore?: boolean
  readonly onSelect: () => void
}

export function MenuButton({ label, children, items, className }: { label: string; children: ReactNode; items: readonly MenuItem[]; className?: string }) {
  const [open, setOpen] = useState(false)
  const [active, setActive] = useState(0)
  const button = useRef<HTMLButtonElement>(null)
  const menu = useRef<HTMLDivElement>(null)
  const id = useId()
  const enabled = items.map((it, i) => (it.disabled ? -1 : i)).filter((i) => i >= 0)

  useEffect(() => {
    if (!open) return
    const close = (e: PointerEvent) => {
      if (!menu.current?.contains(e.target as Node) && !button.current?.contains(e.target as Node)) setOpen(false)
    }
    window.addEventListener('pointerdown', close)
    return () => window.removeEventListener('pointerdown', close)
  }, [open])

  useLayoutEffect(() => {
    if (open) (menu.current?.querySelector(`[data-index="${active}"]`) as HTMLElement | null)?.focus()
  }, [open, active])

  const show = (first: boolean) => {
    setActive(first ? (enabled[0] ?? 0) : (enabled[enabled.length - 1] ?? 0))
    setOpen(true)
  }
  const hide = () => {
    setOpen(false)
    button.current?.focus()
  }
  const step = (d: number) => {
    const i = enabled.indexOf(active)
    setActive(enabled[(i + d + enabled.length) % enabled.length] ?? 0)
  }

  return (
    <span className="menu-wrap">
      <button
        ref={button}
        type="button"
        className={cx('btn btn-ghost menu-button', className)}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onClick={() => (open ? setOpen(false) : show(true))}
        onKeyDown={(e) => {
          if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
            e.preventDefault()
            show(e.key === 'ArrowDown')
          }
        }}
      >
        {children}
        <Icon.chevronDown />
      </button>
      {open && (
        <div
          ref={menu}
          id={id}
          role="menu"
          aria-label={label}
          className="menu"
          onKeyDown={(e) => {
            e.stopPropagation()
            if (e.key === 'ArrowDown') step(1)
            else if (e.key === 'ArrowUp') step(-1)
            else if (e.key === 'Home') setActive(enabled[0] ?? 0)
            else if (e.key === 'End') setActive(enabled[enabled.length - 1] ?? 0)
            else if (e.key === 'Escape' || e.key === 'Tab') hide()
            else return
            e.preventDefault()
          }}
        >
          {items.map((it, i) => (
            <div key={it.id} role="none">
              {it.separatorBefore && <div role="separator" className="menu-sep" />}
              <button
                type="button"
                role={it.checked === undefined ? 'menuitem' : 'menuitemradio'}
                aria-checked={it.checked}
                data-index={i}
                tabIndex={i === active ? 0 : -1}
                disabled={it.disabled}
                className="menu-item"
                onClick={() => {
                  hide()
                  it.onSelect()
                }}
              >
                <span className="menu-check">{it.checked && <Icon.check />}</span>
                {it.icon}
                <span className="menu-label">{it.label}</span>
              </button>
            </div>
          ))}
        </div>
      )}
    </span>
  )
}

// ---------- 对话框 ----------

/** 用原生 <dialog>：自带焦点限制和 Esc 关闭 */
export function Dialog({ open, title, children, actions, onClose, className }: { open: boolean; title: string; children: ReactNode; actions: ReactNode; onClose: () => void; className?: string }) {
  const ref = useRef<HTMLDialogElement>(null)
  const id = useId()
  useEffect(() => {
    const d = ref.current
    if (!d) return
    if (open && !d.open) d.showModal()
    if (!open && d.open) d.close()
  }, [open])
  return (
    <dialog
      ref={ref}
      className={cx('dialog', className)}
      aria-labelledby={id}
      onCancel={(e) => {
        e.preventDefault()
        onClose()
      }}
    >
      <h2 id={id} className="dialog-title">
        {title}
      </h2>
      <div className="dialog-body">{children}</div>
      <div className="dialog-actions">{actions}</div>
    </dialog>
  )
}

// ---------- 空状态、横幅、加载 ----------

export function EmptyState({ icon, title, body, actions, tone }: { icon?: ReactNode; title: string; body?: ReactNode; actions?: ReactNode; tone?: 'error' }) {
  return (
    <div className={cx('empty', tone === 'error' && 'is-error')} role={tone === 'error' ? 'alert' : undefined}>
      {icon && <div className="empty-icon">{icon}</div>}
      <h2 className="empty-title">{title}</h2>
      {body && <p className="empty-body">{body}</p>}
      {actions && <div className="empty-actions">{actions}</div>}
    </div>
  )
}

export function Banner({ tone, icon, children, actions }: { tone: 'info' | 'warning' | 'error'; icon?: ReactNode; children: ReactNode; actions?: ReactNode }) {
  return (
    <div className={cx('banner', `banner-${tone}`)} role={tone === 'error' ? 'alert' : 'status'}>
      {icon ?? (tone === 'info' ? <Icon.info /> : tone === 'warning' ? <Icon.warning /> : <Icon.error />)}
      <span className="banner-text">{children}</span>
      {actions && <span className="banner-actions">{actions}</span>}
    </div>
  )
}

export function Spinner({ label }: { label: string }) {
  return (
    <span className="spinner" role="status">
      <Icon.spinner className="spin" />
      <span>{label}</span>
    </span>
  )
}

export { cx }
