<script setup lang="ts">
// 侧栏里转入后台的批量操作：显示进度，点开可看详情、停止。
import { computed, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import Icon from "./Icon.vue";
import OpBar from "./OpBar.vue";
import OpRunning from "./OpRunning.vue";
import PendingDelete from "./PendingDelete.vue";
import { backgroundJobs, dismissJob, loadPending, pendingDeletes, percent, speed, type OpJob } from "../lib/ops";
import type { PendingDelete as PendingItem } from "../lib/api";
import { store } from "../lib/store";
import { num } from "../lib/format";

const { t } = useI18n();
const openId = ref<string | null>(null);
// 存对象而不是 id：继续后记录会从列表里消失，弹窗要等自己收尾
const pending = ref<PendingItem | null>(null);
onMounted(loadPending);
// 删除账号会一并清掉它的记录
watch(() => store.profiles, loadPending);
const open = computed(() => backgroundJobs.value.find((j) => j.id === openId.value));

function status(j: OpJob) {
  const p = j.progress;
  if (p.finished) return t(p.cancelled ? "ops.stoppedShort" : p.incomplete ? "ops.incompleteShort" : "ops.failedShort", { n: num(p.failed) });
  if (j.stopping) return t("ops.stopping");
  if (p.listing && !p.done && !p.failed) return t("ops.found", { n: num(p.total) });
  if (p.listing) return t("ops.handled", { n: num(p.done + p.failed) });
  return `${num(p.done + p.failed)} / ${num(p.total)}`;
}
function close(j: OpJob) {
  openId.value = null;
  if (j.progress.finished) dismissJob(j.id);
}
</script>

<template>
  <div v-if="backgroundJobs.length || pendingDeletes.length" class="jobs">
    <button v-for="j in backgroundJobs" :key="j.id" class="job" @click="openId = j.id">
      <span class="head"><Icon :name="j.progress.finished ? 'alert' : 'clock'" :size="13" /><span class="ellipsis">{{ j.title }}</span></span>
      <span class="ellipsis muted">{{ j.bucket }}</span>
      <span class="line num muted"><b v-if="!j.progress.finished && !j.stopping && percent(j.progress)">{{ percent(j.progress) }}</b><span class="status">{{ status(j) }}</span></span>
      <span v-if="!j.progress.finished && j.progress.listing && (j.progress.done || j.progress.failed)" class="num muted">{{ t("ops.foundSoFar", { n: num(j.progress.total) }) }}</span>
      <span v-if="!j.progress.finished && !j.stopping && speed(j)" class="num muted">{{ t("ops.perSec", { n: num(Math.round(speed(j))) }) }}</span>
      <OpBar v-if="!j.progress.finished" :p="j.progress" />
    </button>
    <button v-for="d in pendingDeletes" :key="d.id" class="job" @click="pending = d">
      <span class="head warn"><Icon name="alert" :size="13" /><span class="ellipsis">{{ t("ops.pendingTitle") }}</span></span>
      <span class="ellipsis muted">{{ d.bucket }}</span>
      <span class="muted">{{ t("ops.pendingOpen") }}</span>
    </button>
    <OpRunning v-if="open" :job="open" @close="close(open)" />
    <PendingDelete v-if="pending" :item="pending" @close="pending = null" @resumed="pending = null; openId = $event" />
  </div>
</template>

<style scoped>
.jobs { display: flex; flex-direction: column; gap: 6px; margin: 10px 8px 0; }
.job { display: flex; flex-direction: column; gap: 4px; padding: 10px; border-radius: 8px; background: var(--surface); border: 1px solid var(--line); font-size: 12px; text-align: left; color: var(--text); cursor: pointer; min-width: 0; }
.job:hover { border-color: var(--line-strong); }
.line { display: flex; align-items: baseline; flex-wrap: wrap; gap: 2px 6px; }
.line b { font-size: 15px; color: var(--text); }
.head { display: flex; align-items: center; gap: 6px; font-weight: 600; min-width: 0; }
.head.warn { color: var(--warn); }
@media (max-width: 760px) {
  .jobs { position: fixed; left: 8px; right: 8px; bottom: 72px; margin: 0; z-index: 30; }
}
</style>
