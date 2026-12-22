# Lists what a checkpoint's pickle would import, without running it.
import collections, pickletools, sys, zipfile

z = zipfile.ZipFile(sys.argv[1])
for name in (n for n in z.namelist() if n.endswith(".pkl")):
    data = z.read(name)
    seen, strings, memo_ops = collections.Counter(), [], collections.Counter()
    for op, arg, _ in pickletools.genops(data):
        memo_ops[op.name] += 1
        if op.name == "GLOBAL":
            seen[arg.replace(" ", ".")] += 1
        elif op.name == "STACK_GLOBAL":
            seen["STACK_GLOBAL " + ".".join(strings[-2:])] += 1
        elif "UNICODE" in op.name or op.name in ("STRING", "SHORT_BINSTRING"):
            strings.append(str(arg))
    print(name, len(data), "bytes")
    for k, n in seen.most_common():
        print("  imports", k, n)
    print("  ops that build or call:", {k: v for k, v in memo_ops.items() if k in ("REDUCE", "BUILD", "NEWOBJ", "NEWOBJ_EX", "OBJ", "INST", "EXT1", "EXT2", "EXT4", "PERSID", "BINPERSID")})
