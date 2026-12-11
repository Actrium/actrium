import { useState } from 'react';
import { Button, Text, TextInput, View } from 'keel/guest';
import { call as echo } from 'host:service/echo.EchoService.Echo';
import { decodeEchoResponse, encodeEchoRequest } from './protobuf';

export default function RealmEcho() {
  const [message, setMessage] = useState('Hello');
  const [reply, setReply] = useState('');
  const [sending, setSending] = useState(false);

  async function send() {
    const text = message.trim();
    if (!text || sending) return;
    setSending(true);
    setReply('');
    try {
      const result = await echo({ payloadBase64: encodeEchoRequest(text), timeoutMs: 10_000 });
      setReply(decodeEchoResponse(result.payloadBase64).reply);
    } catch (error) {
      setReply(error instanceof Error ? error.message : 'Echo request failed.');
    } finally {
      setSending(false);
    }
  }

  return (
    <View style={{ padding: 24, gap: 12 }}>
      <Text style={{ fontSize: 22, fontWeight: '600' }}>Echo</Text>
      <TextInput
        value={message}
        onChangeText={setMessage}
        placeholder="Message"
        style={{ borderWidth: 1, borderColor: '#94a3b8', borderRadius: 8, padding: 10 }}
      />
      <Button title={sending ? 'Sending…' : 'Send'} onPress={send} disabled={sending || !message.trim()} />
      {reply ? <Text>{reply}</Text> : null}
    </View>
  );
}
