import React, { useState } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import type { Inspection } from './DiscoveryTopology';
import type { DiscoverySnapshot, summarizeDiscovery } from './discovery-graph';

type Summary = ReturnType<typeof summarizeDiscovery>;

function describe(selection: Inspection, snapshot: DiscoverySnapshot, summary: Summary, error?: string) {
  const { connection, packages } = snapshot;
  const status = (id: string) => summary.instanceHealth.get(id)?.status ?? 'UNVERIFIED';
  switch (selection.kind) {
    case 'Overview':
      return ['Overview', snapshot.realm, 'Precheck · ' + summary.health.status,
        'Covered packages · ' + summary.coveredPackages + '/' + packages.length,
        ...summary.red.map(row => 'Failed · ' + row.packageReference + ' · ' + row.id),
        ...(error ? [error] : []),
        ...snapshot.instances.flatMap(row => row.errorMessage ? [row.actrType + ' · ' + row.errorMessage] : []),
        ...packages.map(item => item.reference + ' · ' + item.actrType)];
    case 'Connection':
      return connection && [connection.kind === 'rpc' ? 'Authenticated RPC' : 'Authenticated Attach',
        'Source · ' + connection.frontId, 'Source precheck · ' + status(connection.frontId),
        'Target · ' + connection.serviceId, 'Target precheck · ' + status(connection.serviceId)];
    case 'Dependency':
      return [selection.source + ' → ' + selection.target, 'Dependency alias · ' + selection.alias];
    case 'Package': {
      const item = packages.find(entry => entry.reference === selection.reference);
      return item && ['Package · ' + item.reference, item.actrType,
        ...item.dependencies.map(dep => 'Dependency · ' + dep.alias + ' → ' + dep.targetPackage)];
    }
    case 'Instance': {
      const authenticated = connection && [connection.frontId, connection.serviceId].includes(selection.id);
      const lookup = snapshot.instances.find(entry => entry.actrIds.includes(selection.id));
      return (authenticated || lookup) && ['Instance · ' + selection.id,
        authenticated ? 'Authenticated endpoint' : 'Discovered by type',
        'Precheck · ' + status(selection.id)];
    }
  }
}

export function DiscoveryDetails({ selection, snapshot, summary, error, inspect }: {
  selection?: Inspection; snapshot: DiscoverySnapshot; summary: Summary; error?: string; inspect(value?: Inspection): void;
}) {
  const [raw, setRaw] = useState(false);
  const lines = selection && describe(selection, snapshot, summary, error);
  return (
    <View style={styles.panel}>
      <Pressable accessibilityRole="button" accessibilityState={{ expanded: !!lines }}
        onPress={() => inspect(lines ? undefined : { kind: 'Overview' })}>
        <Text style={styles.title}>{lines ? '▾' : '▸'} Developer details</Text>
      </Pressable>
      {lines && <>
        {lines.map((line, i) => <Text key={i} selectable style={styles.line}>{line}</Text>)}
        <Pressable accessibilityRole="button" accessibilityState={{ expanded: raw }} onPress={() => setRaw(!raw)}>
          <Text style={styles.action}>{raw ? 'Hide JSON' : 'Raw JSON'}</Text>
        </Pressable>
        {raw && <Text selectable style={styles.line}>{JSON.stringify(snapshot, null, 2)}</Text>}
      </>}
    </View>
  );
}

const styles = StyleSheet.create({
  panel: { width: '100%', maxWidth: 960, backgroundColor: '#202735', borderRadius: 8, gap: 10, padding: 14 },
  title: { color: '#f2f4f8', fontSize: 15, fontWeight: '600' },
  line: { color: '#c7d1e0', fontSize: 13 },
  action: { color: '#93c5fd', fontSize: 13, paddingVertical: 5 },
});
