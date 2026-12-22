import AppKit
import Sparkle

/// Sparkle, only in builds whose Info.plist has SUFeedURL and SUPublicEDKey (`build-app.sh X.Y.Z`),
/// so a local build never replaces itself with the published one.
final class UpdateService: NSObject, SPUUpdaterDelegate {
    let isAvailable: Bool
    private var controller: SPUStandardUpdaterController?
    private var showDownloadedUpdate = false

    override init() {
        let info = Bundle.main.infoDictionary ?? [:]
        isAvailable = info["SUFeedURL"] != nil && info["SUPublicEDKey"] != nil
        super.init()
        if isAvailable {
            controller = SPUStandardUpdaterController(startingUpdater: true, updaterDelegate: self, userDriverDelegate: nil)
            turnOnAutomaticInstallOnce()
        }
    }

    // SUAutomaticallyUpdate in Info.plist does not reach those who already answered Sparkle's
    // permission prompt: their saved value wins. Marked done even when Sparkle ignores the change
    // (checks declined or not yet asked), so that a later choice is never overwritten.
    private func turnOnAutomaticInstallOnce() {
        let key = "automaticInstallTurnedOn"
        guard !UserDefaults.standard.bool(forKey: key) else { return }
        controller?.updater.automaticallyDownloadsUpdates = true
        UserDefaults.standard.set(true, forKey: key)
    }

    func checkForUpdates() {
        // A menu bar app (.accessory) would otherwise open the dialog behind other apps.
        NSApp.activate()
        controller?.checkForUpdates(nil)
    }

    // An update downloaded in the background is otherwise installed only when the app quits, and the
    // app is not started again until the next login. Returning false keeps Sparkle's install-on-quit;
    // when this cycle ends, a background check finds the downloaded update and Sparkle shows its own
    // "Install and Relaunch" alert. It is a background check on purpose: a user-initiated check
    // activates the app with "Install and Relaunch" as the default button, so a Return typed in
    // another app would restart PaceRill.
    func updater(_ updater: SPUUpdater, willInstallUpdateOnQuit item: SUAppcastItem, immediateInstallationBlock immediateInstallHandler: @escaping () -> Void) -> Bool {
        showDownloadedUpdate = true
        return false
    }

    func updater(_ updater: SPUUpdater, didFinishUpdateCycleFor updateCheck: SPUUpdateCheck, error: Error?) {
        guard showDownloadedUpdate else { return }
        showDownloadedUpdate = false
        updater.checkForUpdatesInBackground()
    }
}
