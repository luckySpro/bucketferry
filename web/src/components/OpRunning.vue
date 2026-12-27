<script setup lang="ts">
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import Modal from "./Modal.vue";
import Icon from "./Icon.vue";
import { isClean, speed, stopJob, summary, type OpJob } from "../lib/ops";
import { duration, num } from "../lib/format";

const props = defineProps<{ job: OpJob }>();
defineEmits<{ close: [] }>();
const { t } = useI18n();

const p = computed(() => props.job.progress);
const handled = computed(() => p.value.done + p.value.failed);
const rate = computed(() => speed(props.job));
/** 还在列文件、没有开始处理 */
const counting = computed(() => p.value.listing && !handled.value);
const showErrors = ref(false);
const pct = computed(() => (p.value.total && !p.value.listing ? (handled.value / p.value.total) * 100 : 0));
</script>

<template>
  <Modal :title="job.title" :width="500" @close="$emit('close')">
    <div class="prog">
      <div class="where muted"><Icon name="bucket" :size="13" /><span class="ellipsis">{{ job.bucket }}</span></div>

      <div v-if="p.finished" class="row result" :class="isClean(p) ? 'ok-t' : p.cancelled ? '' : 'danger-t'">
        <Icon :name="isClean(p) ? 'check' : 'alert'" :size="16" /><span>{{ summary(p) }}</span>
      </div>
      <div v-else-if="counting">
        <div class="big">{{ t("ops.listing") }}</div>
        <div class="num">{{ t("ops.found", { n: num(p.total) }) }}</div>
        <div v-if="p.dir" class="where muted"><span class="num">{{ p.dir_index }} / {{ p.dir_total }}</span><Icon name="folder" :size="13" /><span class="mono ellipsis" :title="p.dir">{{ p.dir }}</span></div>
      </div>
      <!-- 边列边删：总数还在增加，百分比没有意义 -->
      <div v-else-if="p.listing" class="headline">
        <span class="big num">{{ t("ops.handled", { n: num(handled) }) }}</span>
        <span class="muted num">{{ t("ops.foundSoFar", { n: num(p.total) }) }}</span>
      </div>
      <div v-else class="headline">
        <span class="big num">{{ pct.toFixed(pct < 10 ? 2 : 1) }}%</span>
        <span class="muted num">{{ num(handled) }} / {{ num(p.total) }}</span>
      </div>

      <div class="bar" role="progressbar" :aria-valuenow="p.listing ? undefined : Math.round(pct)" aria-valuemin="0" aria-valuemax="100">
        <i :class="{ wait: p.listing && !p.finished }" :style="p.listing && !p.finished ? {} : { width: pct + '%' }" />
      </div>

      <dl v-if="!counting && !p.finished" class="stats">
        <div><dt>{{ t("ops.succeeded") }}</dt><dd class="num">{{ num(p.done) }}</dd></div>
        <div><dt>{{ t("ops.failed") }}</dt><dd class="num" :class="{ 'danger-t': p.failed }">{{ num(p.failed) }}</dd></div>
        <div><dt>{{ t("ops.speed") }}</dt><dd class="num">{{ rate ? t("ops.perSec", { n: num(Math.round(rate)) }) : "—" }}</dd></div>
        <div><dt>{{ t("ops.eta") }}</dt><dd class="num">{{ rate && !p.listing ? duration((p.total - handled) / rate, t) : "—" }}</dd></div>
      </dl>

      <div v-if="p.retrying && !job.stopping" class="retry small" role="status"><Icon name="refresh" :size="13" />{{ t("ops.retrying", { n: p.retrying }) }}</div>
      <div v-if="!p.finished" class="muted small">{{ t(job.stopping ? "ops.stoppingHint" : "ops.runningHint") }}</div>

      <template v-if="p.errors.length">
        <button class="errtoggle" :aria-expanded="showErrors" @click="showErrors = !showErrors">
          <Icon :name="showErrors ? 'chevronDown' : 'chevron'" :size="13" />{{ t("ops.showErrors") }}
        </button>
        <div v-if="showErrors" class="errs scroll">
          <div v-for="([k, m], i) in p.errors" :key="i" class="err"><span class="mono ellipsis" :title="k">{{ k }}</span><span class="muted selectable">{{ m }}</span></div>
        </div>
      </template>
    </div>
    <template #footer>
      <template v-if="!p.finished">
        <button class="btn danger" :disabled="job.stopping" @click="stopJob(job)">{{ t(job.stopping ? "ops.stopping" : "ops.stop") }}</button>
        <button class="btn primary" @click="$emit('close')">{{ t("ops.toBackground") }}</button>
      </template>
      <button v-else class="btn" @click="$emit('close')">{{ t("common.close") }}</button>
    </template>
  </Modal>
</template>

<style scoped>
.prog { display: flex; flex-direction: column; gap: 10px; }
.where, .headline, .result { display: flex; align-items: center; gap: 6px; min-width: 0; font-size: 12px; }
.headline { align-items: baseline; justify-content: space-between; }
.result { font-size: 14px; font-weight: 600; }
.big { font-size: 26px; font-weight: 600; line-height: 1.3; }
.stats { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 8px; margin: 0; }
.stats div { background: var(--inset); border-radius: var(--radius-sm); padding: 8px 10px; }
.stats dt { font-size: 11px; color: var(--text-3); }
.stats dd { margin: 2px 0 0; font-weight: 600; overflow-wrap: anywhere; }
.errtoggle { display: flex; align-items: center; gap: 4px; align-self: flex-start; border: 0; padding: 0; background: none; color: var(--text-2); font-size: 12px; cursor: pointer; }
.bar i.wait { width: 30%; animation: slide 1.4s ease-in-out infinite; }
@keyframes slide { from { transform: translateX(-100%); } to { transform: translateX(333%); } }
@media (prefers-reduced-motion: reduce) { .bar i.wait { animation: none; } }
@media (max-width: 760px) { .stats { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
.retry { display: flex; align-items: center; gap: 6px; color: var(--warn); }
.small { font-size: 12px; }
.bar { height: 6px; border-radius: 3px; background: var(--inset); overflow: hidden; }
.bar i { display: block; height: 100%; background: var(--accent); transition: width .2s; }
.ok-t { color: var(--ok); }
.danger-t { color: var(--danger); }
.errs { max-height: 160px; display: flex; flex-direction: column; gap: 4px; }
.err { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 8px; font-size: 12px; }
</style>
