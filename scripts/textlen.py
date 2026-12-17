# Tool text the model reads (descriptions + INSTRUCTIONS) must stay at or under LIMIT.
# usage: python3 scripts/textlen.py <rev>   (exit 1 when over)
LIMIT = 20690
import sys,subprocess,re
rev=sys.argv[1]
tot=0
for f in ('relay/src/bridge.rs','relay/src/mcp.rs'):
    s=subprocess.run(['git','show',f'{rev}:{f}'],capture_output=True,text=True,check=True).stdout
    s=s.split('#[cfg(test)]')[0]
    n=sum(len(m) for m in re.findall(r'"description"\s*:\s*"((?:[^"\\]|\\.)*)"',s))
    i=re.search(r'INSTRUCTIONS: &str = "((?:[^"\\]|\\.)*)"',s,re.S)
    il=len(i.group(1)) if i else 0
    print(f,'descriptions',n,'instructions',il); tot+=n+il
print(rev,'total',tot)
sys.exit(1 if tot > LIMIT else 0)
