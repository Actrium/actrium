import { renderDot as renderNativeDot } from '@goaskaway/graphviz-anywhere-rn';
import { assertOfflineGraphviz } from '../../packages/actrium/src/runtime-host/guest-graphviz-policy.mjs';

export * from '@goaskaway/graphviz-anywhere-rn';

export async function renderDot(source, engine, format) {
  assertOfflineGraphviz(source);
  return renderNativeDot(source, engine, format);
}
