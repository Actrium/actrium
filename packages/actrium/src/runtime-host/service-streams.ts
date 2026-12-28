import { serviceFailure, ReportedStreamError, StreamRegistrationCancelled, type Reporter } from './diagnostics';
import { contract, type ServiceStreamChunk } from './contract';

export interface NativeServiceStreamModule {
  subscribeServiceStream(tabId: string, streamId: string): Promise<string>;
  unsubscribeServiceEvents(tabId: string, subscriptionId: string): void;
  /** Window-scoped variants keep restored tabs with the same UUID isolated. */
  subscribeServiceStreamInWindow?(tabId: string, windowId: string, streamId: string): Promise<string>;
  unsubscribeServiceEventsInWindow?(tabId: string, windowId: string, subscriptionId: string): void;
}

type ChunkHandler = (chunk: ServiceStreamChunk) => void;
type EarlyFrame = {
  subscriptionId: string; chunk: ServiceStreamChunk; listeners: ChunkHandler[]; releaseNative?: boolean;
};
type EarlyFrames = { frames: EarlyFrame[]; characters: number };
type StreamRegistration = {
  id?: string;
  stopWatching?: () => void;
  early?: EarlyFrames;
};

const maxEarlyFrames = 256;
const maxRegistrations = 8;
const maxEarlyCharacters = 10_000_000;

export class NativeServiceStreams {
  private readonly streams = new Map<string, StreamRegistration>();
  private readonly pendingNative = new Map<string, Promise<void>>();
  private readonly listeners = new Set<ChunkHandler>();
  private readonly deferredFailures = new Map<string, ServiceStreamChunk>();
  private stopListening?: () => void;
  private disposed = false;

  constructor(
    private readonly tabId: string,
    private readonly native: NativeServiceStreamModule,
    private readonly listen: (listener: (event: unknown) => void) => () => void,
    private readonly windowId?: string,
    private readonly report?: Reporter,
  ) {}

  private subscribeNative(streamId: string): Promise<string> {
    return this.windowId && this.native.subscribeServiceStreamInWindow
      ? this.native.subscribeServiceStreamInWindow(this.tabId, this.windowId, streamId)
      : this.native.subscribeServiceStream(this.tabId, streamId);
  }

  private unsubscribeNative(subscriptionId: string): void {
    if (this.windowId && this.native.unsubscribeServiceEventsInWindow) {
      this.native.unsubscribeServiceEventsInWindow(this.tabId, this.windowId, subscriptionId);
    } else {
      this.native.unsubscribeServiceEvents(this.tabId, subscriptionId);
    }
  }

  async register(
    streamId: string,
    watchRevocation?: (revoke: () => void) => (() => void) | undefined,
  ): Promise<void> {
    if (this.disposed) throw new Error('The Service DataStream bridge is closed.');
    if (this.streams.has(streamId)) throw new Error('Service DataStream is already registered.');
    // Reserve a separate bounded backlog for every admitted registration.
    if (this.streams.size >= maxRegistrations) throw new Error('Too many active Service DataStreams.');
    this.deferredFailures.delete(streamId);
    const registration: StreamRegistration = {};
    this.streams.set(streamId, registration);
    try {
      const stopWatching = watchRevocation?.(() => this.unregisterRegistration(streamId, registration));
      if (this.streams.get(streamId) !== registration) {
        stopWatching?.();
        throw new StreamRegistrationCancelled();
      }
      registration.stopWatching = stopWatching;
      const previous = this.pendingNative.get(streamId);
      if (previous) await previous;
      if (this.streams.get(streamId) !== registration) {
        throw new StreamRegistrationCancelled();
      }
      this.startListening();
      const pending = this.registerNative(streamId, registration);
      // Replacements wait for the native cleanup. The original caller still
      // receives the outcome of its own registration.
      const settled = pending.then(() => {}, () => {});
      this.pendingNative.set(streamId, settled);
      try {
        await pending;
      } finally {
        this.pendingNative.delete(streamId);
      }
    } catch (error) {
      this.unregisterRegistration(streamId, registration);
      throw error;
    }
  }

  private async registerNative(streamId: string, registration: StreamRegistration): Promise<void> {
    registration.early = { frames: [], characters: 0 };
    const id = await this.subscribeNative(streamId);
    if (this.streams.get(streamId) !== registration) {
      this.unsubscribeNative(id);
      throw new StreamRegistrationCancelled();
    }
    registration.id = id;
    if (!registration.early) {
      throw new Error('The Service DataStream early frame buffer is full.');
    }
    for (const frame of this.takeEarlyFrames(registration)) {
      if (frame.subscriptionId !== id) continue;
      const failure = this.dispatchFrame(registration, frame);
      if (failure !== undefined) throw new ReportedStreamError(failure);
      if (this.streams.get(streamId) !== registration) {
        throw new StreamRegistrationCancelled();
      }
    }
  }

  unregister(streamId: string): void {
    this.deferredFailures.delete(streamId);
    const registration = this.streams.get(streamId);
    if (registration) this.unregisterRegistration(streamId, registration);
  }

  private unregisterRegistration(
    streamId: string, registration: StreamRegistration, releaseNative = true,
  ): void {
    if (this.streams.get(streamId) !== registration) return;
    this.streams.delete(streamId);
    this.takeEarlyFrames(registration);
    try {
      registration.stopWatching?.();
      if (releaseNative && registration.id) {
        this.unsubscribeNative(registration.id);
      }
    } finally {
      this.stopListeningIfIdle();
    }
  }

  private takeEarlyFrames(registration: StreamRegistration): EarlyFrame[] {
    const early = registration.early;
    if (!early) return [];
    registration.early = undefined;
    return early.frames;
  }

  private receive(value: unknown): void {
    if (!value || typeof value !== 'object') return;
    const event = value as Partial<ServiceStreamChunk> & {
      tabId?: string; windowId?: string; subscriptionId?: string;
    };
    if (
      event.tabId !== this.tabId ||
      (this.windowId && event.windowId && event.windowId !== this.windowId) ||
      typeof event.streamId !== 'string' ||
      typeof event.subscriptionId !== 'string'
    ) return;
    const registration = this.streams.get(event.streamId);
    if (!registration || (registration.id ? registration.id !== event.subscriptionId : !registration.early)) return;
    const parse = contract.hostModules['host:service-stream'].onChunk.schema!.parseEvent!;
    let frame: EarlyFrame;
    try {
      frame = { subscriptionId: event.subscriptionId, chunk: parse(event), listeners: [...this.listeners] };
    } catch {
      frame = {
        subscriptionId: event.subscriptionId, listeners: [...this.listeners], releaseNative: true,
        chunk: {
          streamId: event.streamId, sequence: '0', payloadBase64: '',
          error: 'The Service reply contained an invalid chunk.', errorCode: 'realm_service_stream_invalid_chunk',
        },
      };
    }
    if (registration.id) {
      if (this.listeners.size > 0) this.flushRegistration(event.streamId, registration);
      if (this.streams.get(event.streamId) === registration) this.dispatchFrame(registration, frame);
      return;
    }
    if (!this.bufferFrame(registration, frame)) this.takeEarlyFrames(registration);
  }

  private bufferFrame(registration: StreamRegistration, frame: EarlyFrame): boolean {
    const { chunk, subscriptionId } = frame;
    const characters = chunk.payloadBase64.length + chunk.streamId.length + chunk.sequence.length
      + subscriptionId.length + (chunk.error?.length ?? 0) + (chunk.errorCode?.length ?? 0);
    const early = registration.early ??= { frames: [], characters: 0 };
    if (early.frames.length >= maxEarlyFrames || early.characters + characters > maxEarlyCharacters) {
      return false;
    }
    early.frames.push(frame);
    early.characters += characters;
    return true;
  }

  private dispatchFrame(registration: StreamRegistration, frame: EarlyFrame): string | undefined {
    let { chunk, releaseNative } = frame;
    const listeners = frame.listeners.filter((listener) => this.listeners.has(listener));
    const recipients = listeners.length ? listeners : [...this.listeners];
    if (recipients.length === 0 && chunk.error === undefined) {
      if (this.bufferFrame(registration, frame)) return;
      chunk = {
        streamId: chunk.streamId, sequence: chunk.sequence, payloadBase64: '',
        error: 'The Service reply buffer is full.', errorCode: 'realm_service_stream_buffer_full',
      };
      releaseNative = true;
    }
    if (this.report && chunk.error !== undefined) {
      chunk = { ...chunk, error: serviceFailure(this.report, chunk.error, chunk.errorCode) };
    }
    this.deliver(chunk, recipients, registration);
    if (chunk.error === undefined) return;
    if (recipients.length === 0) {
      const oldest = this.deferredFailures.keys().next().value;
      if (this.deferredFailures.size >= maxEarlyFrames && oldest !== undefined) this.deferredFailures.delete(oldest);
      this.deferredFailures.set(chunk.streamId, { ...chunk, payloadBase64: '', error: chunk.error.slice(0, 1024) });
    }
    this.unregisterRegistration(chunk.streamId, registration, releaseNative === true);
    return chunk.error;
  }

  private deliver(chunk: ServiceStreamChunk, listeners: ChunkHandler[], registration?: StreamRegistration): void {
    for (const listener of listeners) {
      if (registration && this.streams.get(chunk.streamId) !== registration) return;
      if (!this.listeners.has(listener)) continue;
      try {
        listener(chunk);
      } catch (error) {
        console.warn('[Actrium] Service DataStream handler failed:', error);
      }
    }
  }

  private startListening(): void {
    this.stopListening ??= this.listen((value) => this.receive(value));
  }

  private stopListeningIfIdle(): void {
    // A terminal event must retire a registration even without a Guest listener.
    if (this.streams.size > 0 || this.listeners.size > 0) return;
    const stop = this.stopListening;
    this.stopListening = undefined;
    stop?.();
  }

  subscribe(handler: ChunkHandler): () => void {
    if (this.disposed) return () => {};
    const listener: ChunkHandler = (chunk) => handler(chunk);
    this.listeners.add(listener);
    try {
      this.startListening();
    } catch (error) {
      this.listeners.delete(listener);
      throw error;
    }
    // Do not call Guest code until the owner has received its cleanup handle.
    queueMicrotask(() => this.flushAvailableFrames());
    return () => {
      if (this.listeners.delete(listener)) this.stopListeningIfIdle();
    };
  }

  private flushAvailableFrames(): void {
    if (this.listeners.size === 0) return;
    for (const [streamId, failure] of this.deferredFailures) {
      this.deferredFailures.delete(streamId);
      this.deliver(failure, [...this.listeners]);
    }
    for (const [streamId, registration] of this.streams) {
      if (registration.id && this.listeners.size > 0) this.flushRegistration(streamId, registration);
    }
  }

  private flushRegistration(streamId: string, registration: StreamRegistration): void {
    for (const frame of this.takeEarlyFrames(registration)) {
      if (this.streams.get(streamId) !== registration) break;
      this.dispatchFrame(registration, frame);
    }
  }

  dispose(): void {
    this.disposed = true;
    for (const streamId of this.streams.keys()) this.unregister(streamId);
    this.listeners.clear();
    this.deferredFailures.clear();
    this.stopListeningIfIdle();
  }
}
