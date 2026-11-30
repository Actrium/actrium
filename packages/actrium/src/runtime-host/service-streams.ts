import { contract, type ServiceStreamChunk } from './contract';

export interface NativeServiceStreamModule {
  subscribeServiceStream(tabId: string, streamId: string): Promise<string>;
  unsubscribeServiceEvents(tabId: string, subscriptionId: string): void;
}

type ChunkHandler = (chunk: ServiceStreamChunk) => void;
type EarlyFrame = { subscriptionId: string; chunk: ServiceStreamChunk; listeners: ChunkHandler[] };
type EarlyFrames = { frames: EarlyFrame[]; characters: number };
type StreamRegistration = {
  id?: string;
  stopWatching?: () => void;
  early?: EarlyFrames;
  earlyOverflow?: boolean;
};

const maxEarlyFrames = 256;
const maxEarlyCharacters = 10_000_000;

export class NativeServiceStreams {
  private readonly streams = new Map<string, StreamRegistration>();
  private readonly pendingNative = new Map<string, Promise<void>>();
  private readonly listeners = new Set<ChunkHandler>();
  private stopListening?: () => void;
  private earlyFrames = 0;
  private earlyCharacters = 0;
  private disposed = false;

  constructor(
    private readonly tabId: string,
    private readonly native: NativeServiceStreamModule,
    private readonly listen: (listener: (event: unknown) => void) => () => void,
  ) {}

  async register(
    streamId: string,
    watchRevocation?: (revoke: () => void) => (() => void) | undefined,
  ): Promise<void> {
    if (this.disposed) throw new Error('The Service DataStream bridge is closed.');
    if (this.streams.has(streamId)) throw new Error('Service DataStream is already registered.');
    const registration: StreamRegistration = {};
    this.streams.set(streamId, registration);
    try {
      const stopWatching = watchRevocation?.(() => this.unregisterRegistration(streamId, registration));
      if (this.streams.get(streamId) !== registration) {
        stopWatching?.();
        throw new Error('Service DataStream registration was cancelled.');
      }
      registration.stopWatching = stopWatching;
      const previous = this.pendingNative.get(streamId);
      if (previous) await previous;
      if (this.streams.get(streamId) !== registration) {
        throw new Error('Service DataStream registration was cancelled.');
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
    const id = await this.native.subscribeServiceStream(this.tabId, streamId);
    if (this.streams.get(streamId) !== registration) {
      this.native.unsubscribeServiceEvents(this.tabId, id);
      throw new Error('Service DataStream registration was cancelled.');
    }
    registration.id = id;
    if (registration.earlyOverflow) {
      throw new Error('The Service DataStream early frame buffer is full.');
    }
    for (const frame of this.takeEarlyFrames(registration)) {
      if (frame.subscriptionId !== id) continue;
      this.deliver(registration, frame.chunk, frame.listeners);
      if (frame.chunk.error !== undefined) throw new Error(frame.chunk.error);
      if (this.streams.get(streamId) !== registration) {
        throw new Error('Service DataStream registration was cancelled.');
      }
    }
  }

  unregister(streamId: string): void {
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
        this.native.unsubscribeServiceEvents(this.tabId, registration.id);
      }
    } finally {
      this.stopListeningIfIdle();
    }
  }

  private takeEarlyFrames(registration: StreamRegistration): EarlyFrame[] {
    const early = registration.early;
    if (!early) return [];
    registration.early = undefined;
    this.earlyFrames -= early.frames.length;
    this.earlyCharacters -= early.characters;
    return early.frames;
  }

  private receive(value: unknown): void {
    if (!value || typeof value !== 'object') return;
    const event = value as Partial<ServiceStreamChunk> & { tabId?: string; subscriptionId?: string };
    if (event.tabId !== this.tabId || !event.streamId || !event.subscriptionId) return;
    const registration = this.streams.get(event.streamId);
    if (!registration || (registration.id !== event.subscriptionId && !registration.early)) return;
    if (this.listeners.size === 0 && event.error === undefined) return;
    const parse = contract.hostModules['host:service-stream'].onChunk.schema!.parseEvent!;
    const chunk = parse(event);
    const listeners = [...this.listeners];
    const early = registration.early;
    if (!early) {
      this.deliver(registration, chunk, listeners);
      return;
    }
    const characters = chunk.payloadBase64.length + chunk.streamId.length + chunk.sequence.length
      + event.subscriptionId.length + (chunk.error?.length ?? 0) + (chunk.errorCode?.length ?? 0);
    if (this.earlyFrames >= maxEarlyFrames || this.earlyCharacters + characters > maxEarlyCharacters) {
      this.takeEarlyFrames(registration);
      registration.earlyOverflow = true;
      return;
    }
    early.frames.push({ subscriptionId: event.subscriptionId, chunk, listeners });
    early.characters += characters;
    this.earlyFrames += 1;
    this.earlyCharacters += characters;
  }

  private deliver(registration: StreamRegistration, chunk: ServiceStreamChunk, listeners: ChunkHandler[]): void {
    for (const listener of listeners) {
      if (this.streams.get(chunk.streamId) !== registration) return;
      if (!this.listeners.has(listener)) continue;
      try {
        listener(chunk);
      } catch (error) {
        console.warn('[Actrium] Service DataStream handler failed:', error);
      }
    }
    if (chunk.error !== undefined) this.unregisterRegistration(chunk.streamId, registration, false);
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
    return () => {
      if (this.listeners.delete(listener)) this.stopListeningIfIdle();
    };
  }

  dispose(): void {
    this.disposed = true;
    for (const streamId of this.streams.keys()) this.unregister(streamId);
    this.listeners.clear();
    this.stopListeningIfIdle();
  }
}
