import { isIPv4, isIPv6 } from 'node:net';

/**
 * The key under which per-address limits count a client.
 *
 * An IPv4 address is one key. An IPv6 connection usually owns a whole /64 (often more), and
 * the device can pick any address in it, so counting single IPv6 addresses would let one
 * client bypass every limit. IPv6 addresses therefore count per /64 prefix. IPv4-mapped IPv6
 * addresses (`::ffff:a.b.c.d`) count as their IPv4 address.
 */
export function addressKey(ip: string): string {
  const mapped = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/i.exec(ip);
  if (mapped && isIPv4(mapped[1])) return mapped[1];
  if (!isIPv6(ip)) return ip;
  const [head, tail = ''] = ip.split('%')[0].split('::');
  const left = head ? head.split(':') : [];
  let right = tail ? tail.split(':') : [];
  // An embedded IPv4 part at the end fills the last two groups; only the first four matter.
  if (right.length && right[right.length - 1].includes('.'))
    right = [...right.slice(0, -1), '0', '0'];
  const groups = ip.includes('::')
    ? [...left, ...Array(8 - left.length - right.length).fill('0'), ...right]
    : left;
  return `${groups
    .slice(0, 4)
    .map((g) => parseInt(g, 16).toString(16))
    .join(':')}::/64`;
}
