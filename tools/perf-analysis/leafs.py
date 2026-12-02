import sys, re, collections, gzip
f = gzip.open(sys.argv[1], 'rt', errors='replace')
samples=[]; cur=None
for line in f:
    line=line.rstrip('\n')
    if not line.strip():
        if cur: samples.append(cur); cur=None
        continue
    if line[0] != '\t':
        p=line.split()
        try: cur=[float(p[1].rstrip(':')), p[2].rstrip(':'), []]
        except Exception: cur=None
    elif cur is not None:
        q=line.strip().split(None,1); cur[2].append(q[1] if len(q)>1 else q[0])
cpu=[s for s in samples if s[1].startswith('cpu-clock') and s[2]]
n=len(cpu)
def crate(sym):
    m=re.match(r'_R[A-Za-z]*?(?:Cs[A-Za-z0-9_]{9,13}_)?(\d+)([a-z0-9_]+)',sym)
    if sym.startswith('_R'):
        # first length-prefixed identifier is the crate (possibly after Cs hash)
        m=re.search(r'(?:Cs[A-Za-z0-9]{9,13}_)(\d+)([A-Za-z0-9_]+)',sym)
        if m:
            L=int(m.group(1)); return m.group(2)[:L]
    return sym[:25]
by=collections.Counter(crate(s[2][0]) for s in cpu)
print(n,'samples; self time by crate of the leaf frame:')
for k,v in by.most_common(16): print(f'  {100*v/n:5.1f}%  {k}')
print('top Bevy leaf symbols:')
bev=collections.Counter()
for s in cpu:
    if crate(s[2][0]).startswith('bevy'):
        bev[re.sub(r'Cs[A-Za-z0-9_]{9,13}_','',s[2][0])[:110]]+=1
for k,v in bev.most_common(14): print(f'  {100*v/n:5.2f}%  {k}')
print('top leaf symbols overall:')
allc=collections.Counter(re.sub(r'Cs[A-Za-z0-9_]{9,13}_','',s[2][0])[:120] for s in cpu)
for k,v in allc.most_common(40): print(f'  {100*v/n:5.2f}%  {k}')
