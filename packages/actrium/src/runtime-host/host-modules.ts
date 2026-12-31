import type { HostModulesImplementation } from 'keel/contract';

import type {
  ActriumContract,
  ClipboardWriteTextInput,
  TabSetTitleInput,
  LocalStorageKeyInput,
  LocalStorageReplaceInput,
  LocalStorageSetInput,
  FileImportPickInput,
  FileImportPickOutput,
  FileReadInput,
  ServiceCallInput,
  ServiceEvent,
  ServiceTellInput,
  SpeechInterimHandler,
  SpeechRecognizeInput,
  SpeechRecognizeOutput,
  SpeechStateHandler,
} from './contract';
import { parseEditedFile, parseStoredFile } from './contract';
import type { ServiceUploadFile, ServiceUploadId } from './contract';
import { capabilityMethod, capabilityModule, type FrontCapability } from './capabilities';
import { FRONT_CAPABILITY_DEFINITIONS, HOST_SUPPORTED_CAPABILITIES } from './capability-model';
import type { LocalStorageCall } from './local-storage';
import type { ServiceEventSource } from './service-events';
import type { NativeServiceStreams } from './service-streams';
import { createReporter, serviceOperation, type Reporter } from './diagnostics';
import type { GuestTTS } from './guest-tts';

export type ServiceCallRequest = ServiceCallInput;

export type ServiceCallResult = {
  success: boolean;
  payloadBase64?: string;
  uploadId?: string;
  message?: string;
};

export type ActrCall = (request: {
  requestId: string;
  route: string;
  payloadBase64: string;
  timeoutMs: number;
  upload?: ServiceCallInput['upload'];
}) => Promise<ServiceCallResult>;

/**
 * The implementation map is derived from the contract, so a module that is
 * declared there cannot be skipped here (TypeScript and the runtime
 * `assertImplementationMatchesContract` both enforce it).
 */
export type HostModules = HostModulesImplementation<ActriumContract>;

/** Methods with a real Host implementation, excluding throwing placeholders. */
function supportedMethods(): Readonly<Record<string, ReadonlySet<string>>> {
  const methods: Record<string, Set<string>> = {};
  for (const name of HOST_SUPPORTED_CAPABILITIES) {
    if (FRONT_CAPABILITY_DEFINITIONS[name].grantOnly) continue;
    (methods[capabilityModule(name)] ??= new Set()).add(capabilityMethod(name));
  }
  return methods;
}

export const HOST_SUPPORTED_METHODS = supportedMethods();

/** Modules with a real Host implementation, not just a contract declaration. */
export const HOST_SUPPORTED_MODULES: ReadonlySet<string> = new Set(
  Object.keys(HOST_SUPPORTED_METHODS)
);

function notImplemented(moduleId: string, exportName: string): Error {
  return new Error(`${moduleId}.${exportName} is not implemented`);
}

// `callActr` is expected to resolve with a failure result instead of
// rejecting after the race settles. HostHttpHandler catches transport errors,
// so a late rejection cannot surface as an unhandled rejection here.
function withTimeout<T>(
  promise: Promise<T>,
  timeoutMs: number,
  message = `Service call timed out after ${timeoutMs} ms`
): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(message)), timeoutMs);
  });
  return Promise.race([promise, timeout]).finally(() => {
    if (timer !== undefined) clearTimeout(timer);
  });
}

/**
 * Host-side implementations for the Guest contract. Keel validates this map
 * against the contract at Engine construction time, so a missing capability
 * fails closed before the Guest bundle runs.
 *
 * Placeholder methods throw and stay out of the supported capability sets.
 */
export function createHostModules(options: {
  hasServiceCapability: boolean;
  hasServiceOnCapability: boolean;
  callActr: ActrCall;
  report?: Reporter;
  /** Give a native Host time to return its deadline or setup error over IPC. */
  serviceCallReplyGraceMs?: number;
  serviceEventSource?: ServiceEventSource;
  serviceStreams?: NativeServiceStreams;
  sendServiceUpload?: (input: ServiceUploadFile) => Promise<void>;
  closeServiceUpload?: (input: ServiceUploadId) => Promise<void>;
  authorizeCapability: (capability: FrontCapability) => Promise<void>;
  onCapabilityRevoked?: (
    capability: FrontCapability,
    listener: () => void
  ) => () => void;
  /** Track the complete Guest cleanup for engine reload/tab teardown. */
  trackServiceEventSubscription?: (cleanup: () => void) => () => void;
  writeClipboardText: (text: string) => Promise<void>;
  setActiveTopology?: (edges: [string, string][]) => Promise<void>;
  /** Runtime tab title update, analogous to `document.title`. */
  setTabTitle?: (title: string) => void | Promise<void>;
  localStorage?: LocalStorageCall;
  bindStoredReference?: (resolve: (id: string) => Promise<string>) => void;
  storedFile?: (method: 'get' | 'remove' | 'save' | 'write' | 'edit', request: object) => Promise<unknown>;
  pickFiles?: (input: FileImportPickInput) => Promise<FileImportPickOutput>;
  saveFile?: HostModules['host:file-export']['save'];
  openFilePreview?: (fileId: string, reference?: boolean, name?: string) => Promise<void>;
  releaseCachedFile?: (fileId: string, reference?: boolean) => Promise<void>;
  readFile?: (input: FileReadInput) => Promise<unknown>;
  fileThumbnail?: (fileId: string) => Promise<string | null>;
  recognizeSpeech?: (
    input: SpeechRecognizeInput, onInterim?: SpeechInterimHandler, onState?: SpeechStateHandler
  ) => Promise<SpeechRecognizeOutput>;
  stopSpeech?: () => Promise<void>;
  tts?: GuestTTS;
  onVoiceUnavailable?: (message: string) => void;
}): HostModules {
  const originals = new Set<string>();
  const retained = new Set<string>();
  async function retain(fileId: string, action: 'retain' | 'refresh') {
    try {
      await storage('get', { action, fileId });
      retained.add(fileId);
      return true;
    } catch (error) {
      // An unavailable grant must not turn a successful pick or committed edit into a failed write.
      const report = options.report ?? createReporter('', undefined, undefined);
      report('TAB_001', 'original_reference_persistence', error);
      return false;
    }
  }
  const previewNames = new Map<string, string>();
  let requestSequence = 0;
  const voiceUnavailable = (message: string): Error => {
    options.onVoiceUnavailable?.(message);
    return new Error(message);
  };
  const localStorage: LocalStorageCall = async (operation, input) => {
    await options.authorizeCapability(`host:local-storage.${operation}`);
    if (!options.localStorage) throw new Error('The host local storage module is unavailable.');
    return options.localStorage(operation, input);
  };
  const stored = new Map<string, { name: string; size: number; type: string; fileId: string }>();
  async function storage(method: 'get' | 'remove' | 'save', request: object) {
    await options.authorizeCapability(`host:file-storage.${method}`);
    if (!options.storedFile) throw new Error('File storage is unavailable.');
    return options.storedFile(method, request);
  }
  const activePreview = new Map<string, string>();
  const previews = new Map<string, Promise<string>>();
  async function resolveReference(id: string): Promise<string> {
    if (!stored.has(id)) return id;
    let pending = previews.get(id);
    if (!pending) {
      pending = storage('get', { action: 'open', fileId: id }).then(result => {
        if (typeof result !== 'string') throw new Error('Missing native preview reference.');
        activePreview.set(result, id);
        return result;
      }).catch(error => {
        if (previews.get(id) === pending) previews.delete(id);
        throw error;
      });
      previews.set(id, pending);
    }
    return pending;
  }
  options.bindStoredReference?.(resolveReference);
  async function releaseStored(id: string) {
    stored.delete(id);
    await releasePreview(id);
  }
  async function releasePreview(id: string) {
    const pending = previews.get(id);
    previews.delete(id);
    if (pending) {
      const alias = await pending;
      activePreview.delete(alias);
      await options.releaseCachedFile?.(alias, true);
    }
  }
  async function mutateText<T extends ReturnType<typeof parseStoredFile>>(
    method: 'edit' | 'write', input: object, parse: (result: unknown) => T
  ): Promise<T> {
    await options.authorizeCapability(`host:fs.${method}`);
    if (!options.storedFile) throw new Error('File storage is unavailable.');
    const id = 'fileId' in input && typeof input.fileId === 'string' ? input.fileId.toLowerCase() : undefined;
    if (id && originals.has(id)) {
      await options.authorizeCapability('host:file-reference.write');
      const file = parse(await options.storedFile(method, { ...input, action: method + 'Text', reference: true }));
      if (file.fileId.toLowerCase() !== id) throw new Error('Unexpected file reference.');
      if (retained.has(id)) await retain(id, 'refresh');
      return file;
    }
    const result = await options.storedFile(method, { ...input, action: method + 'Text' });
    const file = parse(result);
    stored.set(file.fileId, file);

    // An open racing the write may still point to the old inode. Invalidate only after commit.
    const report = options.report ?? createReporter('', undefined, undefined);
    if (result && typeof result === 'object' && 'cleanupWarning' in result) {
      report('TAB_001', 'workspace_storage_cleanup', result.cleanupWarning);
    }
    try {
      await releasePreview(file.fileId);
    } catch (error) {
      report('TAB_001', 'workspace_preview_cleanup', error);
    }
    return file;
  }
  let cancelSpeechAuthorization: (() => void) | undefined;
  const speechListeners = new Set<SpeechInterimHandler>();
  const speechStateListeners = new Set<SpeechStateHandler>();
  const emitSpeechInterim: SpeechInterimHandler = (result) => {
    for (const listener of speechListeners) listener(result);
  };
  const emitSpeechState: SpeechStateHandler = (state) => {
    for (const listener of speechStateListeners) listener(state);
  };
  const requireServiceStreams = () => {
    if (!options.serviceStreams) throw new Error('The native Service DataStream bridge is unavailable.');
    return options.serviceStreams;
  };

  function subscribeWithAuthorization<Event>(
    capability: FrontCapability,
    subscribe: (listener: (event: Event) => void) => () => void,
    handler: (event: Event) => void
  ): () => void {
    // Authorize before opening the native or HTTP transport. The cleanup
    // handle remains synchronous and also cancels a pending authorization.
    let disposed = false;
    let unsubscribeTransport: (() => void) | undefined;
    let stopWatchingRevocation: (() => void) | undefined;
    let stopTracking: (() => void) | undefined;
    const cleanup = () => {
      if (disposed) return;
      disposed = true;
      stopWatchingRevocation?.();
      stopWatchingRevocation = undefined;
      stopTracking?.();
      stopTracking = undefined;
      unsubscribeTransport?.();
      unsubscribeTransport = undefined;
    };
    const untrack = options.trackServiceEventSubscription?.(cleanup);
    if (disposed) untrack?.();
    else stopTracking = untrack;
    void options.authorizeCapability(capability).then(
      () => {
        if (disposed) return;
        // Attach revocation before startup. `onCapabilityRevoked` checks
        // the latest snapshot synchronously, so a revoke that landed while
        // authorization was resolving cannot open the transport.
        const stopWatching = options.onCapabilityRevoked?.(capability, cleanup);
        if (disposed) {
          stopWatching?.();
          return;
        }
        stopWatchingRevocation = stopWatching;
        try {
          unsubscribeTransport = subscribe((event) => {
            if (disposed) return;
            try {
              handler(event);
            } catch (error) {
              console.warn('[Actrium] Service event handler failed:', error);
            }
          });
          if (disposed) {
            unsubscribeTransport?.();
            unsubscribeTransport = undefined;
          }
        } catch (error) {
          console.warn('[Actrium] Service event subscription failed:', error);
          cleanup();
        }
      },
      (error) => {
        console.warn('[Actrium] Service subscription authorization rejected:', error);
        cleanup();
      }
    );

    return cleanup;
  }

  return {
    'host:service': {
      call: async (input: ServiceCallInput) => {
        if (!options.hasServiceCapability) {
          throw new Error(
            'The application does not declare the service capability.'
          );
        }
        if (input.upload) await options.authorizeCapability('host:service-stream.send');
        return serviceOperation(options.report, async () => {
          requestSequence += 1;
          const timeoutMs = input.timeoutMs ?? 30_000;
          const call = options.callActr({
            requestId: `service-${Date.now()}-${requestSequence}`,
            route: input.route,
            payloadBase64: input.payloadBase64,
            timeoutMs,
            ...(input.upload === undefined ? {} : { upload: input.upload }),
          });
          // The native renderer owns upload timeouts and releases late upload opens.
          const graceMs = options.serviceCallReplyGraceMs;
          const result = await (input.upload ? call : withTimeout(
            call,
            timeoutMs + (graceMs ?? 0),
            graceMs === undefined ? undefined : 'The Host did not reply to the Service call.'
          ));
          if (!result.success || typeof result.payloadBase64 !== 'string') {
            throw new Error(result.message ?? 'Service call failed');
          }
          return {
            payloadBase64: result.payloadBase64,
            ...(result.uploadId === undefined ? {} : { uploadId: result.uploadId }),
          };
        });
      },
      tell: async (_input: ServiceTellInput) => {
        throw notImplemented('host:service', 'tell');
      },
      on: (handler: (event: ServiceEvent) => void) => {
        if (!options.hasServiceOnCapability) {
          throw new Error(
            'The application does not declare the host:service.on capability.'
          );
        }
        if (!options.serviceEventSource) {
          throw new Error('Service event source is not available.');
        }

        return subscribeWithAuthorization(
          'host:service.on', (listener) => options.serviceEventSource!.subscribe(listener), handler
        );
      },
    },
    'host:service-stream': {
      send: async (input) => {
        await options.authorizeCapability('host:service-stream.send');
        await serviceOperation(options.report, () => {
          if (!options.sendServiceUpload) throw new Error('The native Service upload bridge is unavailable.');
          return options.sendServiceUpload(input);
        });
      },
      closeUpload: async (input) => {
        await options.authorizeCapability('host:service-stream.closeUpload');
        await serviceOperation(options.report, () => {
          if (!options.closeServiceUpload) throw new Error('The native Service upload bridge is unavailable.');
          return options.closeServiceUpload(input);
        });
      },
      register: async ({ streamId }) => {
        await options.authorizeCapability('host:service-stream.register');
        await serviceOperation(options.report, () => requireServiceStreams().register(streamId, (revoke) =>
          options.onCapabilityRevoked?.('host:service-stream.register', revoke),
        ));
      },
      unregister: async ({ streamId }) => {
        await options.authorizeCapability('host:service-stream.unregister');
        requireServiceStreams().unregister(streamId);
      },
      onChunk: (handler) => {
        const streams = requireServiceStreams();
        return subscribeWithAuthorization(
          'host:service-stream.onChunk', (listener) => streams.subscribe(listener), handler
        );
      },
    },
    'host:assets': {
      read: async () => {
        throw notImplemented('host:assets', 'read');
      },
    },
    'host:clipboard': {
      writeText: async (input: ClipboardWriteTextInput) => {
        await options.authorizeCapability('host:clipboard.writeText');
        await options.writeClipboardText(input.text);
      },
    },
    'host:tab': {
      setActiveTopology: async ({ edges }) => {
        await options.authorizeCapability('host:tab.setActiveTopology');
        if (!options.setActiveTopology) throw new Error('No application topology for this tab.');
        await options.setActiveTopology(edges);
      },
      setTitle: async (input: TabSetTitleInput) => {
        await options.authorizeCapability('host:tab.setTitle');
        if (!options.setTabTitle) {
          throw new Error('The host tab title module is unavailable.');
        }
        await options.setTabTitle(input.title);
      },
    },
    'host:local-storage': {
      getItem: (input: LocalStorageKeyInput) => localStorage('getItem', input),
      setItem: async (input: LocalStorageSetInput) => {
        await localStorage('setItem', input);
      },
      removeItem: async (input: LocalStorageKeyInput) => {
        await localStorage('removeItem', input);
      },
      replaceItems: async (input: LocalStorageReplaceInput) => {
        await localStorage('replaceItems', input);
      },
    },
    'host:notifications': {
      show: async () => {
        throw notImplemented('host:notifications', 'show');
      },
    },
    'host:camera': {
      capturePhoto: async () => {
        throw notImplemented('host:camera', 'capturePhoto');
      },
    },
    'host:microphone': {
      record: async () => {
        throw notImplemented('host:microphone', 'record');
      },
    },
    'host:speech': {
      recognize: async (input) => {
        if (!options.recognizeSpeech) throw voiceUnavailable('Speech recognition is unavailable.');
        if (cancelSpeechAuthorization) throw new Error('Speech recognition is already in progress.');
        const cancellation = new Error('Speech recognition was cancelled.');
        let cancel!: () => void;
        const interrupted = new Promise<never>((_, reject) => { cancel = () => reject(cancellation); });
        cancelSpeechAuthorization = cancel;
        try {
          await Promise.race([options.authorizeCapability('host:speech.recognize'), interrupted]);
          if (cancelSpeechAuthorization !== cancel) throw cancellation;
        } finally {
          if (cancelSpeechAuthorization === cancel) cancelSpeechAuthorization = undefined;
        }
        return options.recognizeSpeech(input, speechListeners.size ? emitSpeechInterim : undefined, emitSpeechState);
      },
      onInterimResult: (handler) => {
        speechListeners.add(handler);
        return () => { speechListeners.delete(handler); };
      },
      stop: () => {
        const cancel = cancelSpeechAuthorization;
        if (!cancel) return options.stopSpeech?.();
        cancelSpeechAuthorization = undefined;
        cancel();
      },
      onStateChange: (handler) => {
        speechStateListeners.add(handler);
        return () => { speechStateListeners.delete(handler); };
      },
    },
    'host:tts': {
      speak: async (input) => {
        if (!options.tts) throw voiceUnavailable('Text-to-speech is unavailable.');
        return options.tts.speak(input);
      },
      stop: async () => {
        if (!options.tts) throw new Error('Text-to-speech is unavailable.');
        await options.tts.stop();
      },
    },
    'host:location': {
      getCurrentPosition: async () => {
        throw notImplemented('host:location', 'getCurrentPosition');
      },
    },
    'host:external-link': {
      open: async () => {
        throw notImplemented('host:external-link', 'open');
      },
    },
    'host:navigate': {
      navigate: async () => {
        throw notImplemented('host:navigate', 'navigate');
      },
    },
    'host:file-import': {
      pick: async (input) => {
        if (!options.pickFiles) throw new Error('The host file picker is unavailable.');
        await options.authorizeCapability('host:file-import.pick');
        const selected = await options.pickFiles(input);
        if (selected.files.some((file) => ('fileId' in file) !== Boolean(input.cache || input.reference))) {
          throw new Error('The file picker returned a different attachment representation.');
        }
        for (const file of selected.files) {
          if (!('fileId' in file)) continue;
          const id = file.fileId.toLowerCase();
          previewNames.set(id, file.name);
          if (input.reference && input.source !== 'photos') originals.add(id);
        }
        if (!input.persist || !input.reference || input.source === 'photos') return selected;
        const files = [];
        for (const file of selected.files) {
          const persistent = 'fileId' in file && await retain(file.fileId.toLowerCase(), 'retain');
          files.push(persistent ? { ...file, persistent: true } : file);
        }
        return { files };
      },
      read: async (input) => {
        await options.authorizeCapability('host:file-import.read');
        if (!options.readFile) throw new Error('The selected file reader is unavailable.');
        const chunk = await options.readFile({ ...input, fileId: await resolveReference(input.fileId) });
        if (typeof chunk === 'string' && input.version === undefined) return chunk;
        if (!chunk || typeof chunk !== 'object' || !('base64' in chunk) || typeof chunk.base64 !== 'string' ||
            !('version' in chunk) || typeof chunk.version !== 'string') {
          throw new Error('The selected file did not return a valid read chunk.');
        }
        // A fresh picker ID is also its first version. Saves return a new version under the same ID.
        if (chunk.version.toLowerCase() !== (input.version ?? input.fileId).toLowerCase()) {
          throw new Error('The selected file changed during the read.');
        }
        return chunk.base64;
      },
      thumbnail: async ({ fileId }) => {
        await options.authorizeCapability('host:file-import.thumbnail');
        if (!options.fileThumbnail) throw new Error('The selected file thumbnail is unavailable.');
        return options.fileThumbnail(await resolveReference(fileId));
      },
      openPreview: async ({ fileId, reference }) => {
        await options.authorizeCapability('host:file-import.openPreview');
        if (!options.openFilePreview) throw new Error('The attachment preview is unavailable.');
        await options.openFilePreview(await resolveReference(fileId), reference, stored.get(fileId)?.name ?? previewNames.get(fileId.toLowerCase()));
      },
      release: async ({ fileId, reference }) => {
        await options.authorizeCapability('host:file-import.release');
        if (stored.has(fileId)) return releaseStored(fileId);
        if (!options.releaseCachedFile) throw new Error('The attachment cache is unavailable.');
        if (reference === undefined) await options.releaseCachedFile(fileId);
        else await options.releaseCachedFile(fileId, reference);
        originals.delete(fileId.toLowerCase());
        retained.delete(fileId.toLowerCase());
        previewNames.delete(fileId.toLowerCase());
      },
    },
    'host:fs': {
      write: input => mutateText('write', input, parseStoredFile),
      edit: input => mutateText('edit', input, parseEditedFile),
    },
    'host:file-storage': {
      save: async input => {
        const result = await storage('save', input);
        if (input.action !== 'finish') return null;
        const file = parseStoredFile(result);
        stored.set(file.fileId, file);
        return file;
      },
      get: async ({ fileId, reference }) => {
        if (reference) {
          await options.authorizeCapability('host:file-import.pick');
          const file = parseStoredFile(await storage('get', { action: 'restore', fileId }));
          const id = fileId.toLowerCase();
          if (file.fileId.toLowerCase() !== id || !file.version) throw new Error('Invalid restored original.');
          originals.add(id);
          retained.add(id);
          previewNames.set(id, file.name);
          return { ...file, fileId, persistent: true };
        }
        const file = parseStoredFile(await storage('get', { action: 'get', fileId }));
        if (file.fileId !== fileId) throw new Error('Unexpected stored file.');
        stored.set(fileId, file);
        return file;
      },
      remove: async ({ fileId, reference }) => {
        if (reference) {
          await storage('remove', { action: 'forget', fileId });
          retained.delete(fileId.toLowerCase());
          originals.delete(fileId.toLowerCase());
          previewNames.delete(fileId.toLowerCase());
          return;
        }
        await releaseStored(fileId);
        await storage('remove', { action: 'remove', fileId });
      },
    },
    'host:file-export': {
      save: async (input) => {
        if (input.action === 'reference') {
          const file = stored.get(input.fileId) ?? stored.get(activePreview.get(input.fileId) ?? '');
          if (file) {
            await options.authorizeCapability('host:file-export.save');
            if (!options.saveFile) throw new Error('File export is unavailable.');
            return options.saveFile({ action: 'reference', fileId: await resolveReference(file.fileId) });
          }
          await options.authorizeCapability('host:file-import.pick');
        }
        await options.authorizeCapability('host:file-export.save');
        if (!options.saveFile) throw new Error('The host file export module is unavailable.');
        return options.saveFile(input);
      },
    },
    'host:share': {
      share: async () => {
        throw notImplemented('host:share', 'share');
      },
    },
    'host:net': {
      request: async () => {
        throw notImplemented('host:net', 'request');
      },
    },
  };
}
