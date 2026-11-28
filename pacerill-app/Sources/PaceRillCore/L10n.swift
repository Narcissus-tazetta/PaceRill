import Foundation

/// English or Japanese, following the Mac's preferred language (`-AppleLanguages '(ja)'` on the
/// command line overrides it for one run).
public enum L10n {
    public static let language = resolveLanguage(Locale.preferredLanguages)

    static func resolveLanguage(_ preferredLanguages: [String]) -> String {
        let first = preferredLanguages.first ?? "en"
        return Locale(identifier: first).language.languageCode?.identifier == "ja" ? "ja" : "en"
    }

    // SwiftPM's Bundle.module only looks next to the .app and at the absolute build path, so a
    // distributed app built elsewhere would crash at launch. build-app.sh copies the bundle into
    // Contents/Resources.
    static let resourceBundleURL: URL = {
        let name = "PaceRill_PaceRillCore.bundle"
        let candidates = [Bundle.main.resourceURL, Bundle.main.bundleURL]
            .compactMap { $0?.appendingPathComponent(name, isDirectory: true) }
        return candidates.first { FileManager.default.fileExists(atPath: $0.path) } ?? Bundle.module.bundleURL
    }()

    private static let bundles: [String: Bundle] = {
        let resources = Bundle(url: resourceBundleURL)!
        return Dictionary(uniqueKeysWithValues: ["en", "ja"].map {
            ($0, Bundle(url: resources.url(forResource: $0, withExtension: "lproj")!)!)
        })
    }()
    private static let placeholder = try! NSRegularExpression(pattern: #"\{(\d+)\}"#)

    /// The string for `key`, with `{0}`, `{1}`… replaced by `arguments`.
    public static func text(_ key: String, _ arguments: String...) -> String {
        translated(key, arguments: arguments, language: language)
    }

    static func translated(_ key: String, arguments: [String], language: String) -> String {
        let template = bundles[language]!.localizedString(forKey: key, value: nil, table: nil)
        let result = NSMutableString(string: template)
        for match in placeholder.matches(in: template, range: NSRange(location: 0, length: result.length)).reversed() {
            let index = Int((template as NSString).substring(with: match.range(at: 1)))!
            result.replaceCharacters(in: match.range, with: arguments[index])
        }
        return result as String
    }

    /// Every key of a language's table, for checking that the two languages match.
    static func keys(_ language: String) -> Set<String> {
        let url = bundles[language]!.url(forResource: "Localizable", withExtension: "strings")!
        return Set((NSDictionary(contentsOf: url) as! [String: String]).keys)
    }
}
