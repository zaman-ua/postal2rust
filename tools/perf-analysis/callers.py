import sys, re, collections, gzip
f = gzip.open(sys.argv[1], 'rt', errors='replace')
leaf_pat=sys.argv[2]; depth=int(sys.argv[3]) if len(sys.argv)>3 else 3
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
def clean(s):
    s=re.sub(r'\+0x[0-9a-f]+','',s); s=re.sub(r'Cs[A-Za-z0-9_]{9,13}_','',s); s=re.sub(r'^_R[A-Za-z]*','',s); return s[:58]
hits=[s for s in cpu if leaf_pat in s[2][0]]
print(f'{leaf_pat}: {100*len(hits)/n:.2f}% self ({len(hits)} samples)')
c=collections.Counter(' < '.join(clean(x) for x in s[2][1:1+depth]) for s in hits)
for k,v in c.most_common(10): print(f'  {100*v/n:5.2f}%  {k}')
