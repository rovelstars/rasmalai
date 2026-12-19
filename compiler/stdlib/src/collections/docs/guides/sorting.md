---
title: "Sorting"
description: "Sort an array with sortBy or sortInPlaceBy, stable in both cases."
section: Sorting
order: 50
---

# Sorting

`sortBy(xs, cmp)` returns a new sorted array and leaves `xs` alone; `sortInPlaceBy(xs, cmp)` sorts `xs` itself. Both are the same stable merge sort.

## The comparison

`cmp(a, b)` below zero puts `a` first, above zero puts `b` first, and zero ties them. Tied elements keep their input order, so sorting by one field never shuffles elements equal on that field.

## Sort a copy

```rnx
import { sortBy } from "@std/collections";

let xs = [3, 1, 2];
let sorted = sortBy(xs, (a: Int, b: Int): Int => a - b);
println!(sorted.join(","));
println!(xs.join(","));
```

The lines print `1,2,3` and then `3,1,2`. The comparison `(a, b) => a - b` sorts small numbers first. Swap the subtraction to run the other way:

```rnx
import { sortBy } from "@std/collections";

let xs = [3, 1, 2];
let desc = sortBy(xs, (a: Int, b: Int): Int => b - a);
println!(desc.join(","));
```

That prints `3,2,1`. The input `xs` is still `3,1,2` after both calls.

## Sort a variable in place

```rnx
import { sortBy } from "@std/collections";

let xs = [3, 1, 2];
xs = sortBy(xs, (a: Int, b: Int): Int => a - b);
println!(xs.join(","));
```

That prints `1,2,3`. `sortBy` always returns a new array, so the assign-back is what puts the sorted order into your variable.

Or sort the array itself with `sortInPlaceBy`, which needs no assign-back because the caller's array is sorted in place:

```rnx
import { sortInPlaceBy } from "@std/collections";

let xs = [3, 1, 2];
sortInPlaceBy(xs, (a: Int, b: Int): Int => a - b);
println!(xs.join(","));
```

That prints `1,2,3` as well.

## Sort objects by a field

The comparison can read any field. Elements that tie on the field keep their input order:

```rnx
import { sortBy } from "@std/collections";

class Task {
    let deadline: Int;
    let tag: Int;

    init(deadline: Int, tag: Int) {
        this.deadline = deadline;
        this.tag = tag;
    }
}

let tasks: Array<Task> = [new Task(5, 0), new Task(1, 1), new Task(3, 2), new Task(1, 3)];
let sorted: Array<Task> = sortBy(tasks, (a: Task, b: Task): Int => a.deadline - b.deadline);
for task in sorted {
    println!(task.deadline, task.tag);
}
```

The loop prints `1 1`, `1 3`, `3 2`, `5 0`. The two tasks with deadline `1` stay in their input order, tag `1` before tag `3`. That is the stable part: equal keys never swap.

## Empty and single-element arrays

```rnx
import { sortBy } from "@std/collections";

let empty: Array<Int> = [];
println!(sortBy(empty, (a: Int, b: Int): Int => a - b).length());
println!(sortBy([7], (a: Int, b: Int): Int => a - b).join(","));
```

That prints `0` and `7`. Empty and single-element inputs come back unchanged in content; `sortBy` still returns a new array for them.

## Cost

The sort runs in O(n log n) time in the worst case, whatever the comparison does, as long as the comparison itself is quick. It also holds a second array of the same length while it works.
