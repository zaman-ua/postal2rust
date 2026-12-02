import sys, re, collections, gzip
# input: perf script -F tid,time,event,ip,sym   (text, maybe gzip)
f = gzip.open(sys.argv[1], 'rt', errors='replace') if sys.argv[1].endswith('.gz') else open(sys.argv[1], errors='replace')
samples = []  # (time, event, stack[list])
cur = None
for line in f:
    line = line.rstrip('\n')
    if not line.strip():
        if cur: samples.append(cur); cur = None
        continue
    if line[0] != '\t':
        parts = line.split()
        try:
            cur = [float(parts[1].rstrip(':')), parts[2].rstrip(':'), []]
        except Exception:
            cur = None
    elif cur is not None:
        p = line.strip().split(None, 1)
        cur[2].append(p[1] if len(p) > 1 else p[0])
def clean(s):
    s = re.sub(r'\+0x[0-9a-f]+', '', s)
    s = re.sub(r'Cs[A-Za-z0-9_]{9,13}_', '', s)
    s = re.sub(r'^_R[A-Za-z]*', '', s)
    return s[:70]
samples.sort(key=lambda s: s[0])
blocks = []
for i, s in enumerate(samples[:-1]):
    if s[1].startswith('context-switches'):
        nxt = samples[i + 1][0] - s[0]
        blocks.append((nxt, s))
tot = collections.Counter(); cnt = collections.Counter(); big = []
for d, s in blocks:
    key = ' < '.join(clean(x) for x in s[2][:5])
    tot[key] += d; cnt[key] += 1
    if d > 0.030: big.append((d, s[0], key))
span = samples[-1][0] - samples[0][0]
print(f'{len(samples)} samples over {span:.1f}s; context switches {len(blocks)}; total blocked {sum(tot.values()):.2f}s')
print('--- blocking points by total time (s, count, stack)')
for k, v in tot.most_common(14): print(f'{v:7.3f} {cnt[k]:6d}  {k}')
print('--- blocks over 30 ms (ms, t, stack)')
for d, t, k in sorted(big, reverse=True)[:25]: print(f'{d*1000:6.0f}  {t:10.3f}  {k}')
