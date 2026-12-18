use mud::Engine;
use std::time::Instant;

fn main() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("world.mud");
    for n in [5000, 10000, 100000] {
        let mut w = Engine::default();
        w.execute("begin").unwrap();
        for i in 0..n {
            w.execute(&format!("At({i},{})", i % 10)).unwrap();
        }
        for i in 0..10 {
            w.execute(&format!("Exit({i},{})", i + 10)).unwrap();
        }
        w.execute("CanGo(p,d) :- At(p,r), Exit(r,d)").unwrap();
        w.execute("commit").unwrap();
        w.save(&path).unwrap();
        let mut saves = vec![];
        let mut loads = vec![];
        for _ in 0..7 {
            let start = Instant::now();
            w.save(&path).unwrap();
            saves.push(start.elapsed());
            let mut loaded = Engine::default();
            let start = Instant::now();
            loaded.load(&path).unwrap();
            loads.push(start.elapsed());
            assert_eq!(
                loaded.execute("tables").unwrap(),
                w.execute("tables").unwrap()
            );
            assert_eq!(
                loaded.execute("-At(0,0)").unwrap()["removed"]
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
        }
        saves.sort();
        loads.sort();
        println!(
            "{n} players, {} bytes, median save {:?}, median load {:?}",
            path.metadata().unwrap().len(),
            saves[3],
            loads[3]
        );
    }
}
