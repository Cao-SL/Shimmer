// 状态展示页（V1）：所有基础组件的各种状态、每一种错误码的提示、假后端的错误注入。
// 截图和自动检查（中英文、浅深色、对比度、键盘）都会打开这一页。
import { useState } from 'react'
import { CORE_ERROR_CODES, type ErrorCode, IO_ERROR_CODES } from '../contract/errors.ts'
import type { NumberParamSpec } from '../contract/edit.ts'
import { FAULT_TARGETS, type FakeBackend, type FaultTarget } from '../backend/fake/index.ts'
import type { PhotoFlag } from '../contract/project.ts'
import {
  Banner,
  Button,
  EmptyState,
  FlagButtons,
  FlagView,
  Group,
  IconButton,
  MenuButton,
  Segmented,
  Select,
  Spinner,
  Stars,
  Switch,
  Tabs,
} from '../ui/controls.tsx'
import { useServices } from '../ui/context.tsx'
import { CompareIcon, Icon } from '../ui/icons.tsx'
import { errorText } from '../ui/notices.tsx'
import { SliderRow } from '../ui/SliderRow.tsx'

const SAMPLE: NumberParamSpec = {
  name: 'sample',
  label: { 'zh-CN': '示例', en: 'Sample' },
  type: 'number',
  unit: 'none',
  hard: [-100, 100],
  soft: [-50, 50],
  default: 0,
  step: 1,
}

const ALL_CODES: readonly ErrorCode[] = [...IO_ERROR_CODES, ...CORE_ERROR_CODES]

/** 带参数的错误码给一组示例参数，看文字是否完整 */
const SAMPLE_PARAMS: Partial<Record<ErrorCode, Record<string, string | number>>> = {
  'param-out-of-range': { min: -100, max: 100 },
}

export function DevStates() {
  const { app, t } = useServices()
  const fake = app.backend.kind === 'fake' ? (app.backend as unknown as FakeBackend) : null
  const [seg, setSeg] = useState<'a' | 'b' | 'c'>('a')
  const [tab, setTab] = useState<'one' | 'two'>('one')
  const [on, setOn] = useState(true)
  const [sel, setSel] = useState<'a' | 'b'>('a')
  const [stars, setStars] = useState(3)
  const [flag, setFlag] = useState<PhotoFlag>('pick')
  const [open, setOpen] = useState(true)
  const [slider, setSlider] = useState(20)
  const [target, setTarget] = useState<FaultTarget>('core.preview')
  const [code, setCode] = useState<ErrorCode>('offline')

  return (
    <section className="view" aria-labelledby="states-title">
      <header className="toolbar">
        <h1 id="states-title">{t('dev.states.title')}</h1>
        <span className="hint">{t('dev.states.lead')}</span>
      </header>
      <div className="content">
        <div className="states">
          <Panel title={t('dev.states.buttons')}>
            <div className="states-row">
              <Button variant="primary">{t('dev.states.primary')}</Button>
              <Button>{t('dev.states.secondary')}</Button>
              <Button variant="ghost">{t('dev.states.ghost')}</Button>
              <Button variant="danger" icon={<Icon.trash />}>
                {t('dev.states.danger')}
              </Button>
              <Button variant="primary" busy>
                {t('dev.states.busy')}
              </Button>
              <Button disabled>{t('dev.states.disabled')}</Button>
              <Button variant="primary" size="lg" icon={<Icon.folderOpen />}>
                {t('home.openFolder')}
              </Button>
            </div>
            <div className="states-row">
              <IconButton label={t('editor.undo')}>
                <Icon.undo />
              </IconButton>
              <IconButton label={t('editor.compareHold')} pressed>
                <CompareIcon />
              </IconButton>
              <IconButton label={t('editor.redo')} disabled>
                <Icon.redo />
              </IconButton>
              <span className="tag">RAW</span>
              <span className="tag tag-accent">{t('record.source.ai')}</span>
              <span className="tag tag-danger">{t('photo.unreadable')}</span>
              <kbd className="kbd">Ctrl Z</kbd>
              <Spinner label={t('editor.loading')} />
            </div>
          </Panel>

          <Panel title={t('dev.states.choices')}>
            <div className="states-row">
              <Segmented
                label={t('dev.states.segmented')}
                value={seg}
                onChange={setSeg}
                options={[
                  { value: 'a', label: t('settings.theme.system'), icon: <Icon.system /> },
                  { value: 'b', label: t('settings.theme.light'), icon: <Icon.light /> },
                  { value: 'c', label: t('settings.theme.dark'), icon: <Icon.dark /> },
                ]}
              />
              <Tabs
                label={t('dev.states.tabs')}
                idPrefix="states"
                value={tab}
                onChange={setTab}
                tabs={[
                  { value: 'one', label: t('inspector.adjust') },
                  { value: 'two', label: t('inspector.record') },
                ]}
              />
              <Switch label={t('dev.states.switch')} checked={on} onChange={setOn} />
              <Switch label={t('dev.states.disabled')} checked={false} onChange={() => {}} disabled />
              <Select
                label={t('grid.sort')}
                value={sel}
                onChange={setSel}
                options={[
                  { value: 'a', label: t('grid.sort.name') },
                  { value: 'b', label: t('grid.sort.time') },
                ]}
              />
              <MenuButton
                label={t('editor.variants')}
                items={[
                  { id: '1', label: t('editor.variantN', { n: 1 }), checked: true, onSelect: () => {} },
                  { id: '2', label: t('editor.variantN', { n: 2 }), checked: false, onSelect: () => {} },
                  { id: 'new', label: t('editor.newVariant'), icon: <Icon.plus />, separatorBefore: true, onSelect: () => {} },
                ]}
              >
                {t('editor.variantN', { n: 1 })}
              </MenuButton>
            </div>
            <div className="states-row">
              <Stars value={stars} onChange={setStars} />
              <Stars value={2} />
              <FlagButtons flag={flag} onChange={setFlag} />
              <FlagView flag="pick" />
              <FlagView flag="reject" />
            </div>
          </Panel>

          <Panel title={t('dev.states.sliders')}>
            <div className="states-inspector">
              <Group title={t('dev.states.group')} open={open} onToggle={() => setOpen(!open)} modified={slider !== 0} actions={<button type="button" className="chip" onClick={() => setSlider(0)}>{t('adjust.reset')}</button>}>
                <SliderRow label={t('dev.states.normal')} spec={SAMPLE} value={slider} onChange={(v) => setSlider(v)} />
                <SliderRow label={t('dev.states.outside')} spec={SAMPLE} value={80} onChange={() => {}} />
                <SliderRow label={t('dev.states.disabled')} spec={SAMPLE} value={-30} disabled onChange={() => {}} />
              </Group>
              <Group title={t('dev.states.collapsed')} open={false} onToggle={() => {}}>
                <span />
              </Group>
            </div>
          </Panel>

          <Panel title={t('dev.states.banners')}>
            <Banner tone="info">{t('editor.noGpu')}</Banner>
            <Banner tone="warning" icon={<Icon.lock />}>
              {t('grid.readOnlyLocked')}
            </Banner>
            <Banner
              tone="error"
              actions={
                <Button variant="ghost" onClick={() => {}}>
                  {t('action.retry')}
                </Button>
              }
            >
              {t('grid.scanPartial')} {errorText(t, { code: 'timeout' })}
            </Banner>
            <div className="states-empties">
              <EmptyState icon={<Icon.folder />} title={t('grid.emptyTitle')} body={t('grid.emptyBody')} />
              <EmptyState tone="error" icon={<Icon.offline />} title={t('grid.offlineTitle')} body={errorText(t, { code: 'offline' })} actions={<Button>{t('action.retry')}</Button>} />
            </div>
          </Panel>

          <Panel title={t('dev.states.errors')}>
            <p className="hint">{t('dev.states.errorsLead', { n: ALL_CODES.length })}</p>
            <ul className="states-errors">
              {ALL_CODES.map((c) => (
                <li key={c} className="toast toast-error is-static" data-code={c}>
                  <Icon.error />
                  <code className="states-code">{c}</code>
                  <span className="toast-text">{errorText(t, { code: c, params: SAMPLE_PARAMS[c] })}</span>
                </li>
              ))}
            </ul>
          </Panel>

          {fake && (
            <Panel title={t('dev.states.faults')}>
              <p className="hint">{t('dev.states.faultsLead')}</p>
              <div className="states-row">
                <Select label={t('dev.states.target')} hideLabel={false} value={target} onChange={setTarget} options={FAULT_TARGETS.map((v) => ({ value: v, label: v }))} />
                <Select label={t('dev.states.code')} hideLabel={false} value={code} onChange={setCode} options={ALL_CODES.map((v) => ({ value: v, label: v }))} />
                <Button
                  variant="primary"
                  onClick={() => {
                    fake.injectFault(target, code)
                    app.notify('info', 'dev.states.injected', { vars: { target, code } })
                  }}
                >
                  {t('dev.states.inject')}
                </Button>
                <Button onClick={() => fake.clearFaults()}>{t('dev.states.clear')}</Button>
              </div>
              <div className="states-row">
                <Button onClick={() => fake.setEngineInfo({ renderer: 'cpu', reason: 'no-gpu' })}>{t('dev.states.cpu')}</Button>
                <Button onClick={() => fake.setEngineInfo({ renderer: 'cpu', reason: 'gpu-lost' })}>{t('dev.states.gpuLost')}</Button>
                <Button onClick={() => fake.setEngineInfo({ renderer: 'gpu', reason: null })}>{t('dev.states.gpu')}</Button>
                <Button
                  onClick={() => {
                    const p = app.state.project
                    const photo = p?.photos.find((x) => x.kind === 'photo' && x.status === 'ok')
                    if (p && photo) fake.setPhotoStatus(p.summary.id, photo.id, 'offline')
                  }}
                >
                  {t('dev.states.goOffline')}
                </Button>
              </div>
            </Panel>
          )}
        </div>
      </div>
    </section>
  )
}

function Panel({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <div className="panel">
      <h2 className="panel-title">{title}</h2>
      <div className="panel-body">{children}</div>
    </div>
  )
}
