import { test } from 'node:test';
import assert from 'node:assert/strict';
import { addressKey } from '../apps/server/address.ts';

test('limits count IPv4 per address and IPv6 per /64 prefix', () => {
  assert.equal(addressKey('31.70.119.75'), '31.70.119.75');
  assert.equal(addressKey('::ffff:31.70.119.75'), '31.70.119.75');
  // Every address of one /64 shares a key, however it is written.
  const key = '2a0a:a548:b6e7:0::/64';
  assert.equal(addressKey('2a0a:a548:b6e7:0:bd1e:caa5:4bc3:e0bf'), key);
  assert.equal(addressKey('2a0a:a548:b6e7::1'), key);
  assert.equal(addressKey('2A0A:A548:B6E7:0000:0:0:0:2'), key);
  assert.equal(addressKey('2a0a:a548:b6e7::1%eth0'), key);
  assert.notEqual(addressKey('2a0a:a548:b6e7:1::1'), key);
  assert.equal(addressKey('::1'), '0:0:0:0::/64');
  assert.equal(addressKey('2001:db8::'), '2001:db8:0:0::/64');
  assert.equal(addressKey('64:ff9b::1.2.3.4'), '64:ff9b:0:0::/64');
  assert.equal(addressKey('not an address'), 'not an address');
});
