import React from 'react';
import type { SpeechInterimHandler, SpeechRecognizeInput, SpeechStateHandler } from './contract';
import { availableGuestSpeechModule } from './guest-speech-platform';
import { createSpeechRecognizer, type SpeechRecognitionBackend } from './speech-recognition';

type NativeEventEmitterClass = typeof import('react-native').NativeEventEmitter;
type NativeSpeechModule = SpeechRecognitionBackend &
  NonNullable<ConstructorParameters<NativeEventEmitterClass>[0]>;
type SpeechRequest = { controller: AbortController; finish?: () => void };
type Recognize = ReturnType<typeof createSpeechRecognizer>;

let recognize: Recognize | undefined;

// Loaded lazily so tests and non-native callers can import this module without
// pulling in the React Native runtime.
function reactNative() {
  return require('react-native') as typeof import('react-native');
}

export function isGuestSpeechAvailable(): boolean {
  return nativeSpeechModule() !== undefined;
}

function nativeSpeechModule(): NativeSpeechModule | undefined {
  const { NativeModules, Platform } = reactNative();
  return availableGuestSpeechModule(
    Platform.OS,
    NativeModules.ExpoSpeechRecognition as NativeSpeechModule | undefined,
  );
}

function getRecognizer(): Recognize {
  if (!recognize) {
    const module = nativeSpeechModule();
    if (!module) throw new Error('Speech recognition is unavailable.');
    const { NativeEventEmitter } = reactNative();
    // Bridgeless native methods are populated on access. Copying the module misses lazy methods.
    recognize = createSpeechRecognizer(module, new NativeEventEmitter(module));
  }
  return recognize;
}

export type GuestSpeechOptions = {
  /** Test seam: replace the platform adapter while keeping the hook contract. */
  recognize?: Recognize;
};

export function useGuestSpeech(allowed: boolean, options?: GuestSpeechOptions) {
  const recognizeWith = options?.recognize;
  const currentRequest = React.useRef<SpeechRequest | null>(null);
  const canRecognize = React.useRef(false);
  const [active, setActive] = React.useState(false);

  const cancel = React.useCallback(() => {
    const request = currentRequest.current;
    if (!request) return;
    request.controller.abort();
    currentRequest.current = null;
    setActive(false);
  }, []);

  React.useLayoutEffect(() => {
    canRecognize.current = allowed;
    if (!allowed) cancel();
  }, [allowed, cancel]);

  const stop = React.useCallback(async () => {
    const session = currentRequest.current;
    // Deliver the native state event outside the Guest's stop RPC stack.
    await Promise.resolve();
    if (!session || session !== currentRequest.current) return;
    if (session.finish) session.finish();
    else session.controller.abort();
  }, []);

  const request = React.useCallback(async (
    input: SpeechRecognizeInput, onInterim?: SpeechInterimHandler, onState?: SpeechStateHandler,
    runActivity?: <T>(operation: () => Promise<T>) => Promise<T>
  ) => {
    if (!canRecognize.current) throw new Error('Speech recognition requires the active, authorized tab.');
    if (currentRequest.current) throw new Error('Speech recognition is already in progress.');
    const session: SpeechRequest = { controller: new AbortController() };
    currentRequest.current = session;
    setActive(true);
    try {
      const start = () => (recognizeWith ?? getRecognizer())(input, session.controller.signal, onInterim, {
        onStarted: (finish) => { session.finish = finish; onState?.({ state: 'recording' }); },
        onFinalizing: () => onState?.({ state: 'finalizing' }),
      });
      return await (runActivity ? runActivity(start) : start());
    } finally {
      if (currentRequest.current === session) {
        currentRequest.current = null;
        setActive(false);
      }
    }
  }, [recognizeWith]);

  return { active, request, stop, cancel };
}
