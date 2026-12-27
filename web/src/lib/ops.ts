// 批量操作（删除/移动/复制等）的全局状态：弹窗关掉、切换页面后仍继续，并能随时停止。
import { computed, reactive, ref } from "vue";
import { call, listen, type OpKind, type OpProgress, type PendingDelete } from "./api";
import { errText, toast } from "./store";
import { num } from "./format";
import { i18n } from "../i18n";

export interface OpJob {
  id: string;
  title: string;
  kind: OpKind["kind"];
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

/** 被打断、可以继续的删除 */
export const pendingDeletes = ref<PendingDelete[]>([]);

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
  // 升级前会停下正在进行的删除；万一没升级成，换成“可以继续”的提示
  if (!isClean(p) && job.kind === "delete") {
    loadPending().then(() => {
      if (job.background && pendingDeletes.value.some((d) => d.id === job.id)) dismissJob(job.id);
    });
  }
}

export function onOpFinished(cb: (job: OpJob) => void): () => void {
  finishedCbs.add(cb);
  return () => finishedCbs.delete(cb);
}

export async function loadPending() {
  try {
    pendingDeletes.value = await call<PendingDelete[]>("pending_deletes");
  } catch { /* 只是少一个提示，不打扰用户 */ }
}

export async function discardPending(id: string) {
  await call("pending_delete_discard", { id });
  await loadPending();
}

export async function resumePending(d: PendingDelete): Promise<OpJob> {
  const title = i18n.global.t("ops.deleteTitle", { n: d.keys.length }).replace(/[?？]$/, "");
  const job = await track({ title, kind: "delete", bucket: d.bucket }, () => call<string>("pending_delete_resume", { id: d.id }));
  job.background = true;
  await loadPending();
  return job;
}

export function startOp(a: { title: string; profile: string; bucket: string; keys: string[]; op: OpKind }): Promise<OpJob> {
  return track({ title: a.title, kind: a.op.kind, bucket: a.bucket }, () =>
    call<string>("objects_op", { profile: a.profile, bucket: a.bucket, keys: a.keys, op: a.op }));
}

async function track(a: Pick<OpJob, "title" | "kind" | "bucket">, start: () => Promise<string>): Promise<OpJob> {
  listening ??= listen<OpProgress>("op-progress", (p) => {
    const job = opJobs.find((j) => j.id === p.job_id);
    if (job) apply(job, p);
    else early.set(p.job_id, p);
  });
  await listening;
  const id = await start();
  // 继续删除时沿用原来的 id，先去掉上一次留下的结果
  dismissJob(id);
  opJobs.push({
    id, ...a, background: false, stopping: false, samples: [],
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
