begin
CanGo(p,d) :- Player(p), At(p,r), Exit(r,d)
Player("tom")
At("tom","hall")
Exit("hall","garden")
commit
?Player(name)
?CanGo(p,d)
tables Can
rules Can
-Player("tom")
?CanGo(p,d)
