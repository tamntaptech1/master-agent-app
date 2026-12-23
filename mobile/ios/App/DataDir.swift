import Foundation

/// Makes `url` the folder Rust keeps settings and saves in. It is left out of iCloud and computer backups: it holds what each Mac last said
/// (commands, screen lines, questions).
@discardableResult
func privateDataDir(_ url: URL) -> URL {
    try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
    var dir = url
    var values = URLResourceValues()
    values.isExcludedFromBackup = true
    try? dir.setResourceValues(values)
    return dir
}
