// 缩略图加载：限制同时请求的数量，后请求的先做（快速滚动时先出现眼前的），
// 已经滚出去的请求可以取消；结果按最近使用保留一定数量，内存不随浏览的照片数增长（V8）。
import type { PreviewFrame } from '../backend/api.ts'
import type { ProjectApi } from '../backend/api.ts'
import { toShimmerError } from '../contract/errors.ts'

export interface ThumbRequest {
  readonly projectId: string
  readonly photoId: string
  readonly variantId: string | null
  readonly edge: number
  /** 编辑后加一，让旧的缩略图失效 */
  readonly version: number
}

interface Job {
  readonly key: string
  readonly req: ThumbRequest
  readonly waiters: { resolve: (f: PreviewFrame) => void; reject: (e: unknown) => void }[]
  cancelled: boolean
  started: boolean
}

export const thumbKey = (r: ThumbRequest) => `${r.projectId}/${r.photoId}/${r.variantId ?? ''}/${r.edge}/${r.version}`

/** 没取到时隔多久再试；都不行就显示图标，等照片恢复、滚走再滚回来时重取 */
export const THUMB_RETRY_MS: readonly number[] = [1000, 4000]

/** 再试也不会好的：照片本身解不开、这个项目里没有它 */
const HOPELESS = new Set(['corrupt', 'photoUnopenable', 'not-found', 'permission'])

/** 取一张缩略图，暂时取不到（网络、超时、忙）的隔一会儿再试。cancel 之后不再试 */
export function loadThumb(loader: ThumbLoader, req: ThumbRequest, delays: readonly number[] = THUMB_RETRY_MS): { promise: Promise<PreviewFrame>; cancel: () => void } {
  let live = true
  let job = loader.load(req)
  let timer: ReturnType<typeof setTimeout> | undefined
  const promise = (async () => {
    for (let i = 0; ; i++) {
      try {
        return await job.promise
      } catch (e) {
        if (!live || i >= delays.length || HOPELESS.has(toShimmerError(e).code)) throw e
        await new Promise((r) => (timer = setTimeout(r, delays[i])))
        job = loader.load(req)
      }
    }
  })()
  return {
    promise,
    cancel: () => {
      live = false
      clearTimeout(timer)
      job.cancel()
    },
  }
}

export class ThumbLoader {
  private readonly cache = new Map<string, PreviewFrame>()
  private readonly jobs = new Map<string, Job>()
  private readonly waiting: Job[] = []
  private active = 0
  private readonly api: Pick<ProjectApi, 'thumbnail'>
  private readonly concurrency: number
  private readonly capacity: number

  constructor(api: Pick<ProjectApi, 'thumbnail'>, concurrency = 4, capacity = 400) {
    this.api = api
    this.concurrency = concurrency
    this.capacity = capacity
  }

  /** 已经有的直接给 */
  peek(req: ThumbRequest): PreviewFrame | undefined {
    const key = thumbKey(req)
    const hit = this.cache.get(key)
    if (hit) {
      this.cache.delete(key)
      this.cache.set(key, hit)
    }
    return hit
  }

  load(req: ThumbRequest): { promise: Promise<PreviewFrame>; cancel: () => void } {
    const hit = this.peek(req)
    if (hit) return { promise: Promise.resolve(hit), cancel: () => {} }
    const key = thumbKey(req)
    let job = this.jobs.get(key)
    if (!job) {
      job = { key, req, waiters: [], cancelled: false, started: false }
      this.jobs.set(key, job)
      this.waiting.push(job)
    } else if (job.cancelled) {
      job.cancelled = false
      if (!job.started && !this.waiting.includes(job)) this.waiting.push(job)
    }
    const j = job
    let waiter!: Job['waiters'][number]
    const promise = new Promise<PreviewFrame>((resolve, reject) => {
      waiter = { resolve, reject }
      j.waiters.push(waiter)
    })
    this.pump()
    return {
      promise,
      cancel: () => {
        const i = j.waiters.indexOf(waiter)
        if (i >= 0) j.waiters.splice(i, 1)
        if (j.waiters.length === 0) j.cancelled = true
      },
    }
  }

  /** 缓存里有多少张（V8 的测试看它不超过上限） */
  get size() {
    return this.cache.size
  }

  clear() {
    this.cache.clear()
  }

  private pump() {
    while (this.active < this.concurrency && this.waiting.length) {
      const job = this.waiting.pop()!
      if (job.cancelled) {
        this.jobs.delete(job.key)
        continue
      }
      job.started = true
      this.active++
      const r = job.req
      this.api
        .thumbnail(r.projectId, r.photoId, r.variantId, r.edge)
        .then(
          (frame) => {
            this.cache.set(job.key, frame)
            while (this.cache.size > this.capacity) this.cache.delete(this.cache.keys().next().value!)
            for (const w of job.waiters) w.resolve(frame)
          },
          (e: unknown) => {
            for (const w of job.waiters) w.reject(e)
          },
        )
        .finally(() => {
          this.jobs.delete(job.key)
          this.active--
          this.pump()
        })
    }
  }
}
