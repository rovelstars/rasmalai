# @std/realm

A `Realm` scopes the registrations of one live plugin or driver instance, and `unload` tears them down in reverse order. The same package carries the sectioned container, seam registry, and digest check a loader needs.

```rnx
import { Emitter, Realm } from "@std/realm";

fn Main(): Int {
    let realm = Realm.create();
    let clicks = new Emitter<String>();
    clicks.on((v: String): Void => println!("click " + v));
    realm.trackEmitter<String>(clicks);
    realm.onUnload((): Void => println!("realm closed"));
    clicks.emit("save");
    realm.unload();
    println!(clicks.listenerCount(), realm.isActive());
    return 0;
}
```

This prints `click save`, `realm closed`, then `0 false`.

Read the [overview](/docs/@std/realm/overview) or open the [API reference](/docs/@std/realm/api).
