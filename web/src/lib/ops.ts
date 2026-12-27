// 批量操作（删除/移动/复制等）的全局状态：弹窗关掉、切换页面后仍继续，并能随时停止。
import { computed, reactive } from "vue";
import { call, listen, type OpKind, type OpProgress } from "./api";
import { errText, toast } from "./store";
import { num } from "./format";
import { i18n } from "../i18n";

export interface OpJob {
  id: string;
  title: string;
  bucket: string;
  progress: OpProgress;
  /** 没有弹窗在显示它，由侧栏卡片接管 */
  background: boolean;
  stopping: boolean;
  /** 最近一分钟的（时间, 已处理数），用来估算速度 */
  samples: [number, number][];
}

export const opJobs = reactive<OpJob[]>([]);
export const backgroundJobs = computed(() => opJobs.filter((j) => j.background));

/** 事件可能比命令的返回值先到，先存着。 */
const early = new Map<string, OpProgress>();
const finishedCbs = new Set<(job: OpJob) => void>();
let listening: Promise<unknown> | undefined;

/** 全部成功：没有失败、没有报错，也不是中途停止。 */
export const isClean = (p: OpProgress) => p.finished && !p.cancelled && !p.failed && !p.incomplete && !p.errors.length;

export function summary(p: OpProgress): string {
  const { t } = i18n.global;
  // 目录没列完时总数未知，不报“未处理”的数量
  if (p.incomplete && p.cancelled && !p.done && !p.failed) return t("ops.stoppedListing");
  if (p.incomplete) return t(p.cancelled ? "ops.stoppedIncomplete" : "ops.incomplete", { done: num(p.done), failed: num(p.failed) });
  return p.cancelled
    ? t("ops.stopped", { done: num(p.done), failed: num(p.failed), left: num(p.total - p.done - p.failed) })
    : t("ops.finished", { done: num(p.done), failed: num(p.failed) });
}

/** 总数算出来之前没有百分比，返回空串。 */
export function percent(p: OpProgress): string {
  if (p.listing || !p.total) return "";
  const v = ((p.done + p.failed) / p.total) * 100;
  return `${v.toFixed(v < 10 ? 2 : 1)}%`;
}

/** 每秒处理的文件数；采样不足 2 秒时返回 0（界面显示为估算中）。 */
export function speed(job: OpJob): number {
  const a = job.samples[0];
  const b = job.samples[job.samples.length - 1];
  return a && b[0] - a[0] >= 2000 ? ((b[1] - a[1]) * 1000) / (b[0] - a[0]) : 0;
}

function apply(job: OpJob, p: OpProgress) {
  job.progress = p;
  // 删除是边列边删，列举还没完也在处理
  if (!p.listing || p.done || p.failed) {
    const now = Date.now();
    job.samples.push([now, p.done + p.failed]);
    while (job.samples.length > 2 && now - job.samples[0][0] > 60_000) job.samples.shift();
  }
  if (!p.finished) return;
  if (isClean(p)) {
    toast(summary(p));
    // 弹窗里的任务由弹窗自己收尾
    if (job.background) dismissJob(job.id);
  } else if (job.background) {
    toast(`${job.title} ${summary(p)}`, p.cancelled ? "info" : "danger");
  }
  finishedCbs.forEach((cb) => cb(job));
}

export function onOpFinished(cb: (job: OpJob) => void): () => void {
  finishedCbs.add(cb);
  return () => finishedCbs.delete(cb);
}

export async function startOp(a: { title: string; profile: string; bucket: string; keys: string[]; op: OpKind }): Promise<OpJob> {
  listening ??= listen<OpProgress>("op-progress", (p) => {
    const job = opJobs.find((j) => j.id === p.job_id);
    if (job) apply(job, p);
    else early.set(p.job_id, p);
  });
  await listening;
  const id = await call<string>("objects_op", { profile: a.profile, bucket: a.bucket, keys: a.keys, op: a.op });
  opJobs.push({
    id, title: a.title, bucket: a.bucket, background: false, stopping: false, samples: [],
    progress: { job_id: id, total: 0, done: 0, failed: 0, listing: true, dir_index: 0, dir_total: 0, dir: "", finished: false, cancelled: false, incomplete: false, retrying: 0, errors: [] },
  });
  const job = opJobs[opJobs.length - 1];
  const p = early.get(id);
  early.delete(id);
  if (p) apply(job, p);
  return job;
}

export async function stopJob(job: OpJob) {
  job.stopping = true;
  try {
    await call("objects_op_cancel", { jobId: job.id });
  } catch (e) {
    job.stopping = false;
    toast(errText(e), "danger");
  }
}

export function dismissJob(id: string) {
  const i = opJobs.findIndex((j) => j.id === id);
  if (i >= 0) opJobs.splice(i, 1);
}
