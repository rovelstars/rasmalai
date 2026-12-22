use frontend::check::check_source;

fn errs(src: &str) -> Vec<diagnostics::Diagnostic> {
    match check_source(src) {
        Ok(_) => Vec::new(),
        Err(e) => e,
    }
}

// A three-parameter method (array, tag, array) with a substantial body in
// the same module as a scanTail-shaped free function must not change how
// the walker's parameter types are read for that function. Regression pin
// for the stage-0 walker corruption reported during the runtime
// self-hosting port (phase 10m), where scanTail bodies drew spurious
// E108s once the natural syncFromAny signature was restored.
#[test]
fn three_param_method_does_not_corrupt_scan_tail_params() {
    let src = r##"
class ScanCarry {
    let inString: Bool;
    let endsBackslash: Bool;
    let trailingOdd: Bool;
    init(inString: Bool, endsBackslash: Bool, trailingOdd: Bool) {
        this.inString = inString;
        this.endsBackslash = endsBackslash;
        this.trailingOdd = trailingOdd;
    }
}

fn scanTail(base: Int, carry: ScanCarry, out: Array<Int>, start: Int, end: Int): Void {
    let escaped = carry.endsBackslash && carry.trailingOdd;
    let i = start;
    while i < end {
        let b = (i & 255) + base;
        if escaped {
            escaped = false;
            i = i + 1;
            continue;
        }
        if carry.inString {
            if b == 92 {
                escaped = true;
            }
            if b == 34 {
                carry.inString = false;
            }
            i = i + 1;
            continue;
        }
        if b == 34 {
            carry.inString = true;
        }
        out.push(base + (i - start));
        i = i + 1;
    }
    carry.endsBackslash = false;
    carry.trailingOdd = false;
}

class Scanner {
    static fn scanTail(base: Int, carry: ScanCarry, out: Array<Int>, start: Int, end: Int): Void {
        scanTail(base, carry, out, start, end);
    }
}

class RtNativeArray {
    let slots: Array<Int>;
    let lenVal: Int;
    fn syncFromAny(srcWords: Array<Int>, tag: Int, events: Array<String>): Void {
        let isStr = tag == 3;
        let slen = srcWords.length();
        let dlen = this.lenVal;
        let shared = slen;
        if dlen < shared {
            shared = dlen;
        }
        let i = 0;
        while i < shared {
            let raw = srcWords[i] & 65535;
            if isStr && raw != 0 {
                events.push("retain:" + raw.toString());
            }
            this.slots[i] = raw;
            i = i + 1;
        }
        if slen > dlen {
            let j = dlen;
            while j < slen {
                let raw2 = srcWords[j];
                if isStr && raw2 != 0 {
                    events.push("retain:" + raw2.toString());
                }
                this.slots.push(raw2);
                j = j + 1;
            }
        }
        this.lenVal = slen;
    }
}

fn Main(): Int {
    let carry = new ScanCarry(false, false, false);
    let out: Array<Int> = [];
    Scanner.scanTail(0, carry, out, 0, 2);
    let arr = new RtNativeArray();
    arr.slots.push(41);
    arr.lenVal = 1;
    let events: Array<String> = [];
    arr.syncFromAny([7, 8, 9], 3, events);
    return out.length() + arr.lenVal;
}
"##;
    let e = errs(src);
    assert!(e.is_empty(), "{e:?}");
}
