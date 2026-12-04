// Stand-in for the capture helper inside the UI lock's throwaway app copy. It
// captures NOTHING and injects nothing: it only says it is alive, so the app
// behaves normally while the lock drives its screens.
import Foundation

setvbuf(stdout, nil, _IONBF, 0)
func now() -> Int { Int(Date().timeIntervalSince1970 * 1000) }
print(#"{"type":"permission_status","accessibility":true,"input_monitoring":true}"#)
print(#"{"type":"ready"}"#)
Thread.detachNewThread {
    while true {
        print(#"{"type":"heartbeat","timestamp_ms":\#(now()),"tap_enabled":true}"#)
        Thread.sleep(forTimeInterval: 2)
    }
}
while readLine() != nil {}   // commands are ignored; exit when the app goes away
