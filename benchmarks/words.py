counts = {}
for i in range(600_000):
    word = f"w{i * 7919 % 5003}"
    counts[word] = counts.get(word, 0) + 1
top = sorted(counts.items(), key=lambda e: [-e[1], e[0]])[:3]
print(len(counts), " ".join(map(lambda e: f"{e[0]}:{e[1]}", top)))
