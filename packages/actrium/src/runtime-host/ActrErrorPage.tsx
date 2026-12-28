import React from 'react';
import { StyleSheet, Text, View, useColorScheme } from 'react-native';
import { describeActrError } from './actr-error';
import { tabFailure, type Reporter } from './diagnostics';

type BoundaryProps = React.PropsWithChildren<{
  report: Reporter;
  onFailure?: (code: string) => void;
  fallback?: (code: string) => React.ReactNode;
}>;

export class TabErrorBoundary extends React.Component<BoundaryProps, { crashed: boolean; code?: string }> {
  state: { crashed: boolean; code?: string } = { crashed: false };

  static getDerivedStateFromError() {
    return { crashed: true };
  }

  componentDidCatch(error: Error) {
    const { code } = tabFailure(this.props.report, 'GUEST_ROOT_CRASHED', error);
    this.setState({ code });
    this.props.onFailure?.(code);
  }

  render() {
    if (!this.state.crashed) return this.props.children;
    if (!this.state.code) return null;
    return this.props.fallback?.(this.state.code) ?? <ActrErrorPage code={this.state.code} />;
  }
}

export function ActrErrorPage({ code, detail }: { code: unknown; detail?: string }) {
  const error = describeActrError(code, detail);
  const dark = useColorScheme() === 'dark';
  const backgroundColor = dark ? '#1c1c1e' : '#f6f6f7';
  const color = dark ? '#f5f5f7' : '#1d1d1f';
  const secondaryColor = dark ? '#b3b3b7' : '#59595f';
  return (
    <View style={[styles.page, { backgroundColor }]}>
      <View style={styles.content}>
        <Text accessibilityRole="header" style={[styles.title, { color }]}>{error.title}</Text>
        <Text style={{ color }}>{error.message}</Text>
        {error.detail && <Text selectable style={{ color }}>{error.detail}</Text>}
        <Text selectable style={[styles.code, { color: secondaryColor }]}>{error.code}</Text>
      </View>
    </View>
  );
}

const styles = StyleSheet.create({
  page: { flex: 1, justifyContent: 'center', alignItems: 'center', padding: 24 },
  content: { width: '100%', maxWidth: 420, gap: 8 },
  title: { fontSize: 21, fontWeight: '600' },
  code: { marginTop: 6, fontFamily: 'Menlo', fontSize: 11 },
});
