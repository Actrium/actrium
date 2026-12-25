import React, { useContext, useEffect, useRef } from 'react';
import { NativeModules, Pressable, Text, View, useColorScheme, type ViewStyle } from 'react-native';
import type { MenuOption, MenuProps, SelectProps } from 'keel/guest';
import { Svg } from './guest-svg-renderer';
import { guestMenuEntries, isGuestMenuOption } from './guest-menu-options';
import { completeGuestMenu } from './guest-menu-selection';

export const guestMenuNames = ['Select', 'Menu'] as const;
export type GuestMenuTheme = 'light' | 'dark';
export const GuestColorSchemeContext = React.createContext<GuestMenuTheme | undefined>(undefined);

type Component = typeof guestMenuNames[number];
type Anchor = { x: number; y: number; width: number; height: number };
type MenuContent = {
  component: Component;
  anchor: Anchor;
  items: readonly MenuOption[];
  selectedValue?: string;
  theme?: GuestMenuTheme;
};
type NativeGuestMenu = {
  show(tabId: string, reloadKey: number, contentJSON: string): Promise<string | null>;
  // Window-scoped variant (iOS): restored tabs can share their UUID and reload
  // key across iPad windows, so the originating window must route the request.
  showInWindow?(tabId: string, reloadKey: number, contentJSON: string, windowId: string): Promise<string | null>;
};
type ShowMenu = (content: MenuContent) => Promise<string | null>;

const MIN_OPAQUE_SURFACE_ALPHA = 0.85;

function parseAlphaToken(raw: string): number {
  const token = raw.trim();
  if (token.endsWith('%')) {
    const pct = Number(token.slice(0, -1));
    return Number.isFinite(pct) ? pct / 100 : Number.NaN;
  }
  return Number(token);
}

function parseChannelToken(raw: string): number {
  const token = raw.trim();
  if (token.endsWith('%')) {
    const pct = Number(token.slice(0, -1));
    return Number.isFinite(pct) ? (pct / 100) * 255 : Number.NaN;
  }
  return Number(token);
}

function parseOpaqueRgb(input: unknown): [number, number, number] | undefined {
  if (typeof input !== 'string') return undefined;
  const normalized = input.trim().toLowerCase();
  if (!normalized || normalized === 'transparent') return undefined;
  if (normalized === 'white') return [255, 255, 255];
  if (normalized === 'black') return [0, 0, 0];

  if (normalized.startsWith('#')) {
    const hex = normalized.slice(1);
    if (hex.length === 3 || hex.length === 4) {
      const r = Number.parseInt(hex[0]! + hex[0]!, 16);
      const g = Number.parseInt(hex[1]! + hex[1]!, 16);
      const b = Number.parseInt(hex[2]! + hex[2]!, 16);
      const a = hex.length === 4 ? Number.parseInt(hex[3]! + hex[3]!, 16) / 255 : 1;
      if ([r, g, b, a].every(Number.isFinite) && a >= MIN_OPAQUE_SURFACE_ALPHA) return [r, g, b];
      return undefined;
    }
    if (hex.length === 6 || hex.length === 8) {
      const r = Number.parseInt(hex.slice(0, 2), 16);
      const g = Number.parseInt(hex.slice(2, 4), 16);
      const b = Number.parseInt(hex.slice(4, 6), 16);
      const a = hex.length === 8 ? Number.parseInt(hex.slice(6, 8), 16) / 255 : 1;
      if ([r, g, b, a].every(Number.isFinite) && a >= MIN_OPAQUE_SURFACE_ALPHA) return [r, g, b];
      return undefined;
    }
    return undefined;
  }

  const rgbMatch = /^rgba?\(([^)]+)\)$/.exec(normalized);
  if (!rgbMatch) return undefined;
  const body = rgbMatch[1]!.trim();
  let channels: string[];
  let alphaRaw: string | undefined;
  if (body.includes(',')) {
    const parts = body.split(',');
    if (parts.length !== 3 && parts.length !== 4) return undefined;
    channels = parts.slice(0, 3);
    alphaRaw = parts[3];
  } else {
    const slashParts = body.split('/');
    if (slashParts.length > 2) return undefined;
    channels = slashParts[0]!.trim().split(/\s+/);
    if (channels.length !== 3) return undefined;
    alphaRaw = slashParts[1];
  }
  const r = parseChannelToken(channels[0]!);
  const g = parseChannelToken(channels[1]!);
  const b = parseChannelToken(channels[2]!);
  const a = alphaRaw !== undefined ? parseAlphaToken(alphaRaw) : 1;
  if (![r, g, b, a].every(Number.isFinite) || a < MIN_OPAQUE_SURFACE_ALPHA) return undefined;
  return [
    Math.min(255, Math.max(0, r)),
    Math.min(255, Math.max(0, g)),
    Math.min(255, Math.max(0, b)),
  ];
}

export function extractBackgroundColor(style: unknown): string | undefined {
  if (!style) return undefined;
  if (Array.isArray(style)) {
    let found: string | undefined;
    for (const item of style) {
      const next = extractBackgroundColor(item);
      if (next !== undefined) found = next;
    }
    return found;
  }
  if (typeof style === 'object' && 'backgroundColor' in style) {
    const candidate = (style as { backgroundColor?: unknown }).backgroundColor;
    return typeof candidate === 'string' ? candidate : undefined;
  }
  return undefined;
}

export function inferColorSchemeFromBackground(backgroundColor: unknown): GuestMenuTheme | undefined {
  const rgb = parseOpaqueRgb(backgroundColor);
  if (!rgb) return undefined;
  const [r, g, b] = rgb;
  const luminance = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255;
  return luminance >= 0.5 ? 'light' : 'dark';
}

export function inferGuestSurfaceColorScheme(node: React.ReactNode): GuestMenuTheme | undefined {
  let current: React.ReactNode = node;
  for (let depth = 0; depth < 2; depth += 1) {
    if (!React.isValidElement<{ style?: unknown; children?: React.ReactNode }>(current)) {
      return undefined;
    }
    const inferred = inferColorSchemeFromBackground(extractBackgroundColor(current.props.style));
    if (inferred) return inferred;
    const children = React.Children.toArray(current.props.children);
    if (children.length !== 1) return undefined;
    current = children[0];
  }
  return undefined;
}

export function createGuestSurfaceView<P extends { style?: unknown; children?: React.ReactNode }>(
  ViewComponent: React.ComponentType<P>,
) {
  const GuestSurfaceView = React.forwardRef<unknown, P>((props, ref) => {
    const inherited = useContext(GuestColorSchemeContext);
    const surfaceScheme = props.children != null
      ? inferColorSchemeFromBackground(extractBackgroundColor(props.style))
      : undefined;
    const element = React.createElement(
      ViewComponent as React.ComponentType<Record<string, unknown>>,
      { ...props, ref },
    );
    // Keep the provider mounted unconditionally so changing between a contrasting
    // surface, an inherited-matching surface, and a translucent background never
    // changes the element type and remounts the subtree.
    return (
      <GuestColorSchemeContext.Provider value={surfaceScheme ?? inherited}>
        {element}
      </GuestColorSchemeContext.Provider>
    );
  });
  GuestSurfaceView.displayName = 'GuestSurfaceView';
  return GuestSurfaceView;
}

type TriggerProps = {
  component: Component;
  title: string;
  items: readonly MenuOption[];
  selectedValue?: string;
  disabled?: boolean;
  theme?: GuestMenuTheme;
  accessibilityLabel?: string;
  testID?: string;
  style?: SelectProps['style'];
  children?: React.ReactNode;
  onSelect: (value: string) => void | PromiseLike<void>;
  show: ShowMenu;
  onError: (error: unknown) => void;
};

function resolveTriggerTheme(
  explicitTheme: unknown,
  style: unknown,
  guestColorScheme: GuestMenuTheme | undefined,
  hostColorScheme: string | null | undefined,
): GuestMenuTheme {
  if (explicitTheme === 'dark' || explicitTheme === 'light') return explicitTheme;
  const ownBackgroundScheme = inferColorSchemeFromBackground(extractBackgroundColor(style));
  if (ownBackgroundScheme) return ownBackgroundScheme;
  if (guestColorScheme === 'dark' || guestColorScheme === 'light') return guestColorScheme;
  return hostColorScheme === 'dark' ? 'dark' : 'light';
}

function useMenuTrigger(props: TriggerProps, resolvedTheme: GuestMenuTheme) {
  const trigger = useRef<React.ElementRef<typeof Pressable>>(null);
  const pending = useRef(false);
  const mounted = useRef(false);
  const current = useRef(props);
  current.current = props;
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  const { component, items, selectedValue, show, onError, disabled } = props;
  const unavailable = disabled || !Array.isArray(items) || !items.some((item) => isGuestMenuOption(item) && !item.disabled);
  function open() {
    if (pending.current || unavailable || !trigger.current) return;
    pending.current = true;
    // Fabric's page coordinates are relative to the renderer's React Native root.
    trigger.current.measure((_x, _y, width, height, x, y) => {
      if (!mounted.current || ![x, y, width, height].every(Number.isFinite) || width <= 0 || height <= 0) {
        pending.current = false;
        return;
      }
      void completeGuestMenu(
        show({ component, items, selectedValue, anchor: { x, y, width, height }, theme: resolvedTheme }),
        () => { pending.current = false; },
        (value) => {
          const latest = current.current;
          if (mounted.current && !latest.disabled && Array.isArray(latest.items) &&
              latest.items.some((item) => isGuestMenuOption(item) && item.value === value && !item.disabled)) {
            return latest.onSelect(value);
          }
        },
        onError,
      );
    });
  }
  return { trigger, unavailable, open };
}

function MenuTrigger(props: TriggerProps) {
  const { component, title, accessibilityLabel, style, testID, theme } = props;
  const guestColorScheme = useContext(GuestColorSchemeContext);
  const hostColorScheme = useColorScheme();
  const resolvedTheme = resolveTriggerTheme(theme, style, guestColorScheme, hostColorScheme);
  const { trigger, unavailable, open } = useMenuTrigger(props, resolvedTheme);
  const dark = resolvedTheme === 'dark';
  const select = component === 'Select';
  const color = dark ? '#f5f5f5' : '#0f1115';
  return (
    <Pressable ref={trigger} collapsable={false} accessibilityRole={select ? 'combobox' : 'button'}
      accessibilityLabel={accessibilityLabel ?? title} accessibilityValue={select ? { text: title } : undefined}
      disabled={unavailable} testID={testID} onPress={open}
      style={[{
        minHeight: select ? 36 : 30, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between',
        paddingHorizontal: select ? 15 : 8, borderRadius: select ? 18 : 8,
        backgroundColor: select ? (dark ? '#353638' : '#f1f3f5') : 'transparent',
        opacity: unavailable ? 0.5 : 1,
      }, style as ViewStyle]}
    >
      {props.children ?? <Text numberOfLines={1} style={{ color, fontSize: select ? 14 : 17, lineHeight: select ? 20 : undefined, flexShrink: 1 }}>
        {title}
      </Text>}
      {select ? <SelectChevron color={dark ? '#b3b7bd' : '#62666b'} /> : null}
    </Pressable>
  );
}

function SelectChevron({ color }: { color: string }) {
  return (
    <View pointerEvents="none" style={{
      width: 12, height: 16, marginLeft: 8, flexShrink: 0, alignItems: 'center', justifyContent: 'center',
    }}>
      {Svg ? <Svg width={14} height={14} viewBox="0 0 14 14"
        paths={[{ d: 'M3 5.5 L7 9.5 L11 5.5', fill: 'none', stroke: color, strokeWidth: 1.25,
          strokeLinecap: 'round', strokeLinejoin: 'round' }]} />
        : <Text style={{ color, lineHeight: 16 }}>⌄</Text>}
    </View>
  );
}

export function createGuestMenuComponents(tabId: string, reloadKey: number, onError: (error: unknown) => void,
  bridge: NativeGuestMenu | undefined = NativeModules.GuestMenu, windowId?: string) {
  if (typeof bridge?.show !== 'function') return undefined;
  const show: ShowMenu = async ({ component, anchor, items, selectedValue, theme }) => {
    const entries = guestMenuEntries(items);
    const contentJSON = JSON.stringify({ component, anchor, items: entries, selectedValue, theme });
    // Prefer the window-scoped bridge when the shell provides both the window
    // ID and the method; older shells (macOS) only implement `show`.
    if (windowId && typeof bridge.showInWindow === 'function') {
      return bridge.showInWindow(tabId, reloadKey, contentJSON, windowId);
    }
    return bridge.show(tabId, reloadKey, contentJSON);
  };

  return {
    Select({ options, value, placeholder, onValueChange, ...props }: SelectProps) {
      const selected = Array.isArray(options)
        ? options.find((option) => isGuestMenuOption(option) && option.value === value)
        : undefined;
      return <MenuTrigger {...props} component="Select" items={options} selectedValue={selected?.value}
        title={selected?.label ?? placeholder ?? ''} onSelect={onValueChange} show={show} onError={onError} />;
    },
    Menu({ items, onSelect, children, ...props }: MenuProps) {
      return <MenuTrigger {...props} component="Menu" items={items} onSelect={onSelect} show={show} onError={onError}>
        {children as React.ReactNode}
      </MenuTrigger>;
    },
  };
}
