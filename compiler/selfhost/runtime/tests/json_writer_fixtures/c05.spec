boxint A1 1
boxint A2 2
str AS 78
rawint A0 0
arr ELEM elem A1,AS,A0
write ELEM
arr NEST elem ELEM,A2
write NEST
arr PX1 proxy A1
write PX1
arr PX2 proxy A1,A2
write PX2
arr PX0 proxy -
write PX0
arrnone AN none A1,A2
write AN
otherheap OH
write OH
arr MT elem -
write MT
dumpword ELEM
