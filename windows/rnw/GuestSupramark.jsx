import React from 'react';
import { GuestMarkdown } from '../../packages/actrium/src/runtime-host/guest-markdown-renderer.supramark';
import { createMarkdownParseScheduler } from '../../packages/actrium/src/runtime-host/markdown-parse-scheduler.mjs';

const createMessageScheduler = createMarkdownParseScheduler();

export function Supramark(props) {
  return <GuestMarkdown {...props} createMessageScheduler={createMessageScheduler} />;
}
