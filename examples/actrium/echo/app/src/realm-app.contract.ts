import { defineKeelContract, rpc } from 'keel/contract';

export const contract = defineKeelContract({
  version: '1.0.0',
  hostModules: { 'host:service': { call: rpc() } },
  guestExports: {},
});
