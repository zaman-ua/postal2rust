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
samples.sort(key=lambda s:s[0])
def clean(s):
    s=re.sub(r'\+0x[0-9a-f]+','',s); s=re.sub(r'Cs[A-Za-z0-9_]{9,13}_','',s); s=re.sub(r'^_R[A-Za-z]*','',s); return s[:60]
# on-CPU runs: consecutive cpu-clock samples with no context switch between
runs=[]; run=[]
for s in samples:
    if s[1].startswith('context-switches'):
        if run: runs.append(run); run=[]
    else: run.append(s)
if run: runs.append(run)
long=[r for r in runs if len(r)>=25]
print(len(runs),'on-CPU runs;', len(long),'of them >= 25 samples (~50 ms)')
for r in sorted(long,key=len,reverse=True)[:12]:
    dur=r[-1][0]-r[0][0]
    # most common frame at depth ~ (below bevy system): find first non-bevy ancestors by counting leaf-most frames containing p2game/uscript/p2
    c=collections.Counter()
    for s in r:
        st=[clean(x) for x in s[2]]
        key=next((x for x in st if re.search(r'p2game|uscript|p2gles|p2anim|p2physics|p2collide|p2fx|p2canvas|p2sound',x)), st[0] if st else '?')
        c[key]+=1
    print(f'{dur*1000:6.0f} ms  {len(r):3d} samples at t={r[0][0]:.2f}: ', '; '.join(f'{k} x{v}' for k,v in c.most_common(4)))
