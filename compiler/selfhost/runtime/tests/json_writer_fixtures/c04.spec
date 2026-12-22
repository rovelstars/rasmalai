gmapraw M0
boxint V1 11
str K1 61
gset M0 K1 V1
write M0
gmap M
write M
str KA 61
boxint VA 1
gset M KA VA
str KB 62
boxint VB 2
gset M KB VB
boxint KI 7
boxint VI 3
gset M KI VI
boxbool KBL 1
gset M KBL VI
boxfloat KF 3ff8000000000000
gset M KF VI
boxother K6 6 KA
gset M K6 VI
boxother KN 4 -
gset M KN VI
write M
str KA2 61
boxint VA2 99
gset M KA2 VA2
write M
boxcount KA
boxcount KA2
gdel M KB
gdel M KB
write M
gget M KA
gget M KB
freegmap M
