import React, { useEffect, useRef, useState } from 'react';
import { Animated, Pressable, ScrollView, StyleSheet, Text, View } from 'react-native';
import type { Health } from './discovery-assurance';
import type { DiscoveredPackage, DiscoveryConnection } from './discovery-graph';

export type Inspection =
  | { kind: 'Overview' | 'Connection' }
  | { kind: 'Package'; reference: string }
  | { kind: 'Instance'; id: string }
  | { kind: 'Dependency'; source: string; alias: string; target: string };

type Inspect = (selection: Inspection) => void;
type Props = {
  packages: DiscoveredPackage[];
  connection?: DiscoveryConnection;
  discovering: boolean;
  inspect: Inspect;
  healthFor(id: string): Health | undefined;
  renderInstance(id: string, connected: boolean): React.ReactNode;
};

const green = '#4ade80';
const yellow = '#facc15';
const red = '#f87171';
const muted = '#94a3b8';
const gap = 154;

function precheck(item: DiscoveredPackage, { healthFor, discovering }: Props) {
  const statuses = item.instances.map(instance => healthFor(instance.id)?.status);
  if (statuses.includes('PRECHECK_RED')) return { color: red, label: 'Failed' };
  if (item.lookup?.errorMessage) return { color: muted, label: 'Lookup failed' };
  if (!item.lookup && discovering) return { color: yellow, label: 'Discovering…' };
  if (!item.lookup || item.lookup.limitReached || !statuses.length ||
    statuses.some(status => !status || status === 'UNVERIFIED')) {
    return { color: muted, label: 'Unverified' };
  }
  if (statuses.includes('PRECHECK_YELLOW')) return { color: yellow, label: 'Native workload' };
  return { color: green, label: 'Passed' };
}

function DiscoveryPulse() {
  const offset = useRef(new Animated.Value(0)).current;
  useEffect(() => {
    const motion = Animated.loop(Animated.timing(offset, {
      toValue: 28, duration: 1000, useNativeDriver: false, isInteraction: false,
    }));
    motion.start();
    return () => motion.stop();
  }, [offset]);
  return <Animated.View style={[styles.pulse, { transform: [{ translateY: offset }] }]} />;
}

function PackageHeader({ item, graph }: { item: DiscoveredPackage; graph: Props }) {
  const { color, label } = precheck(item, graph);
  return (
    <Pressable accessibilityRole="button" onPress={() => graph.inspect({ kind: 'Package', reference: item.reference })}
      style={styles.column}>
      <View style={styles.branch}>
        <View testID={'precheck-' + item.reference} style={{ backgroundColor: color, width: 2, height: 36 }} />
        {!item.lookup && graph.discovering && <DiscoveryPulse />}
        <Text style={[styles.branchLabel, { color }]}>{label}</Text>
        <View style={[styles.down, { borderTopColor: color }]} />
      </View>
      <View style={styles.card}>
        <Text accessibilityRole="header" style={styles.title}>{item.reference}{item.role ? ' · ' + item.role : ''}</Text>
        <Text style={styles.body}>{item.actrType}</Text>
      </View>
    </Pressable>
  );
}

function Dependency({ link, inspect }: { link: Extract<Inspection, { kind: 'Dependency' }>; inspect: Inspect }) {
  return (
    <Pressable accessibilityRole="button" style={styles.link} onPress={() => inspect(link)}>
      <Text style={styles.caption}>{link.alias} → {link.target}</Text>
      <View style={styles.row}>
        {Array.from({ length: 12 }, (_, i) => <View key={i} style={styles.dash} />)}
        <View style={[styles.arrow, { borderLeftColor: muted }]} />
      </View>
    </Pressable>
  );
}

function Connection({ connection, inspect }: { connection: DiscoveryConnection; inspect: Inspect }) {
  return (
    <Pressable accessibilityRole="button" style={styles.link} onPress={() => inspect({ kind: 'Connection' })}>
      <Text accessibilityRole="header" style={[styles.caption, { color: green }]}>Authenticated connection</Text>
      <View style={styles.row}>
        <View testID="authenticated-link" style={{ backgroundColor: green, flex: 1, height: 3, alignSelf: 'center' }} />
        <View style={[styles.arrow, { borderLeftColor: green }]} />
      </View>
      <Text style={styles.caption}>{connection.kind === 'attach' ? 'Front → Service Attach' : 'Front → Service RPC channel'}</Text>
    </Pressable>
  );
}

function Instances({ item, graph }: { item: DiscoveredPackage; graph: Props }) {
  const lookup = item.lookup;
  return (
    <View style={styles.instances}>
      {item.instances.map(instance => (
        <React.Fragment key={instance.id}>{graph.renderInstance(instance.id, instance.connected)}</React.Fragment>
      ))}
      {!item.instances.length && (
        <Text style={styles.body}>
          {lookup ? (lookup.errorMessage ? 'Instance lookup failed' : 'No instances discovered')
            : (graph.discovering ? 'Discovering instances…' : 'Instances unchecked')}
        </Text>
      )}
      {lookup?.errorMessage && <Text selectable style={styles.body}>{lookup.errorMessage}</Text>}
      {lookup?.limitReached && <Text style={styles.body}>Instance lookup limit reached</Text>}
    </View>
  );
}

function dependencyLinks(packages: DiscoveredPackage[]) {
  return packages.map(item => item.dependencies.map(dep => ({
    kind: 'Dependency' as const, source: item.reference, target: dep.targetPackage, alias: dep.alias,
  })));
}

export function DiscoveryTopology(graph: Props) {
  const { packages, connection, inspect } = graph;
  const [width, setWidth] = useState(0);
  const column = Math.max(218, Math.floor((width - gap) / 2));
  const contentWidth = packages.length * column + (packages.length - 1) * gap;
  const links = dependencyLinks(packages);
  const extra = links.flatMap((group, i) => group.filter(link => link.target !== packages[i + 1]?.reference));
  return (
    <View testID="discovery-topology" style={styles.graph} onLayout={event => setWidth(event.nativeEvent.layout.width)}>
      <ScrollView horizontal accessibilityLabel="Package and instance relationships">
        <View>
          <View style={styles.row}>
            {packages.map((item, i) => (
              <React.Fragment key={item.reference}>
                <View style={{ width: column }}><PackageHeader item={item} graph={graph} /></View>
                {i + 1 < packages.length && (
                  <View style={styles.gap}>
                    {links[i].filter(link => link.target === packages[i + 1].reference).map(link =>
                      <Dependency key={link.alias} link={link} inspect={inspect} />)}
                  </View>
                )}
              </React.Fragment>
            ))}
          </View>
          <View style={styles.row}>
            {packages.map((item, i) => (
              <React.Fragment key={item.reference}>
                <View style={{ width: column }}><Instances item={item} graph={graph} /></View>
                {i + 1 < packages.length && (
                  <View style={{ width: gap, paddingTop: 14 }}>
                    {i === 0 && connection && <Connection connection={connection} inspect={inspect} />}
                  </View>
                )}
              </React.Fragment>
            ))}
          </View>
        </View>
      </ScrollView>
      <Text style={styles.legend}>↓ Package precheck     ┄▶ Declared dependency     ━▶ Authenticated channel
        {width > 0 && contentWidth > width && '     ·     Scroll horizontally to see the full graph'}
      </Text>
      {extra.map(link => (
        <View key={JSON.stringify(link)} style={styles.row}>
          <Text style={styles.end}>{link.source}</Text>
          <View style={{ width: gap }}><Dependency link={link} inspect={inspect} /></View>
          <Text style={styles.end}>{link.target}</Text>
        </View>
      ))}
    </View>
  );
}

const styles = StyleSheet.create({
  graph: { width: '100%', maxWidth: 960 },
  row: { flexDirection: 'row' },
  column: { flexGrow: 1 },
  pulse: { position: 'absolute', top: 0, width: 6, height: 8, borderRadius: 3, backgroundColor: yellow },
  branch: { alignItems: 'center' },
  branchLabel: { position: 'absolute', left: '53%', top: 11, fontSize: 12 },
  down: { borderWidth: 6, borderColor: 'transparent', borderBottomWidth: 0, borderTopWidth: 8 },
  card: { flexGrow: 1, padding: 14, gap: 6, borderTopLeftRadius: 8, borderTopRightRadius: 8, backgroundColor: '#202735' },
  title: { color: '#f2f4f8', fontSize: 15, fontWeight: '600' },
  body: { color: '#c7d1e0', fontSize: 13 },
  gap: { width: gap, paddingTop: 44, justifyContent: 'center' },
  link: { paddingVertical: 6, gap: 4 },
  caption: { color: '#c7d1e0', fontSize: 12, textAlign: 'center', paddingHorizontal: 4 },
  dash: { backgroundColor: muted, height: 2, marginRight: 4, flex: 1, alignSelf: 'center' },
  arrow: { borderWidth: 5, borderColor: 'transparent', borderRightWidth: 0, borderLeftWidth: 8 },
  instances: { backgroundColor: '#202735', padding: 10, gap: 6, borderBottomLeftRadius: 8, borderBottomRightRadius: 8 },
  legend: { color: muted, fontSize: 12, marginVertical: 14, textAlign: 'center' },
  end: { flex: 1, color: '#e2e8f0', textAlign: 'center', alignSelf: 'center' },
});
