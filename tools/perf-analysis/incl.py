import sys, re, collections, gzip
f = gzip.open(sys.argv[1], 'rt', errors='replace')
targets = sys.argv[2:]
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
cpu=[s for s in samples if s[1].startswith('cpu-clock')]
n=len(cpu)
print(n,'cpu-clock samples')
def clean(s):
    s=re.sub(r'\+0x[0-9a-f]+','',s); s=re.sub(r'Cs[A-Za-z0-9_]{9,13}_','',s); s=re.sub(r'^_R[A-Za-z]*','',s); return s[:80]
for t in targets:
    hits=[s for s in cpu if any(t in x for x in s[2])]
    leafs=[s for s in cpu if s[2] and t in s[2][0]]
    print(f'{t}: inclusive {100*len(hits)/n:.2f}%  self {100*len(leafs)/n:.2f}%')
    # callers (frame above the first match)
    c=collections.Counter()
    for s in hits:
        i=next(i for i,x in enumerate(s[2]) if t in x)
        for j in range(i+1, min(i+4,len(s[2]))):
            pass
        c[' < '.join(clean(x) for x in s[2][i+1:i+4])]+=1
    for k,v in c.most_common(5): print(f'    {100*v/n:5.2f}%  {k}')
