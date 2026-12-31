subscribe ["CanTake"]
begin
CanTake(zone,name,item) :- Player(zone,name), Item(zone,item)
Player(0,"tom")
Item(0,"torch")
Player(1,"eve")
Item(1,"key")
commit
?CanTake(zone,name,item)
?CanTake(0,"tom","key")
-Item(0,"torch")
?CanTake(zone,name,item)
status
