// 图标：Lucide（ISC）加几个自绘的。尺寸由 CSS 的 .icon（--size-icon）决定，颜色跟随文字颜色（currentColor）。
import {
  ArrowLeft,
  Ban,
  Check,
  ChevronDown,
  ChevronRight,
  CircleExclamationPoint,
  Clock,
  Columns2,
  Copy,
  Eye,
  EyeOff,
  FileQuestionMark,
  Flag,
  Folder,
  FolderOpen,
  HardDrive,
  House,
  Image,
  ImageOff,
  Info,
  Layers,
  LayoutGrid,
  LoaderCircle,
  Lock,
  type LucideIcon,
  type LucideProps,
  Maximize,
  Monitor,
  Moon,
  PanelRightClose,
  PanelRightOpen,
  Plus,
  Redo2,
  RefreshCw,
  RotateCcw,
  Server,
  Settings,
  SlidersHorizontal,
  Share,
  Star,
  Sun,
  Trash,
  TriangleExclamationPoint,
  Undo2,
  Usb,
  Video,
  WifiOff,
  X,
  ZoomIn,
  ZoomOut,
} from 'lucide-react'
import type { SVGProps } from 'react'

const wrap = (Icon: LucideIcon) => {
  const Wrapped = ({ className, ...props }: LucideProps) => (
    <Icon className={className ? `icon ${className}` : 'icon'} strokeWidth={1.75} aria-hidden="true" focusable="false" {...props} />
  )
  Wrapped.displayName = Icon.displayName
  return Wrapped
}

export const Icon = {
  back: wrap(ArrowLeft),
  reject: wrap(Ban),
  check: wrap(Check),
  chevronDown: wrap(ChevronDown),
  chevronRight: wrap(ChevronRight),
  error: wrap(CircleExclamationPoint),
  recent: wrap(Clock),
  split: wrap(Columns2),
  copy: wrap(Copy),
  eye: wrap(Eye),
  eyeOff: wrap(EyeOff),
  unsupported: wrap(FileQuestionMark),
  export: wrap(Share),
  flag: wrap(Flag),
  folder: wrap(Folder),
  folderOpen: wrap(FolderOpen),
  local: wrap(HardDrive),
  home: wrap(House),
  image: wrap(Image),
  imageOff: wrap(ImageOff),
  info: wrap(Info),
  layers: wrap(Layers),
  grid: wrap(LayoutGrid),
  spinner: wrap(LoaderCircle),
  lock: wrap(Lock),
  fit: wrap(Maximize),
  system: wrap(Monitor),
  dark: wrap(Moon),
  panelClose: wrap(PanelRightClose),
  panelOpen: wrap(PanelRightOpen),
  plus: wrap(Plus),
  redo: wrap(Redo2),
  refresh: wrap(RefreshCw),
  reset: wrap(RotateCcw),
  settings: wrap(Settings),
  shared: wrap(Server),
  removable: wrap(Usb),
  adjust: wrap(SlidersHorizontal),
  star: wrap(Star),
  light: wrap(Sun),
  trash: wrap(Trash),
  warning: wrap(TriangleExclamationPoint),
  undo: wrap(Undo2),
  video: wrap(Video),
  offline: wrap(WifiOff),
  close: wrap(X),
  zoomIn: wrap(ZoomIn),
  zoomOut: wrap(ZoomOut),
}

type SvgProps = SVGProps<SVGSVGElement>

/** 自绘：前后对比（左半边实心） */
export function CompareIcon(props: SvgProps) {
  return (
    <svg className="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.75} aria-hidden="true" focusable="false" {...props}>
      <rect x="3.5" y="4.5" width="17" height="15" rx="2" />
      <path d="M12 4.5v15" />
      <path d="M5.5 6.5h6.5v11H5.5z" fill="currentColor" stroke="none" />
    </svg>
  )
}

/** 自绘：浮光的标志（一道斜光） */
export function LogoMark(props: SvgProps) {
  return (
    <svg className="logo" viewBox="0 0 24 24" aria-hidden="true" focusable="false" {...props}>
      <rect x="2" y="2" width="20" height="20" rx="6" fill="currentColor" />
      <path d="M6 16.5 L16.5 6 M9 18 L18 9" stroke="var(--color-on-accent)" strokeWidth={2} strokeLinecap="round" />
    </svg>
  )
}
