import Foundation
import NaturalLanguage
#if compiler(>=6.2) && canImport(Translation)
import Translation

@available(macOS 26, *)
private func languages() async -> [[String: String]] {
    let availability: LanguageAvailability
    #if compiler(>=6.3)
    if #available(macOS 26.4, *) {
        availability = LanguageAvailability(preferredStrategy: .highFidelity)
    } else {
        availability = LanguageAvailability()
    }
    #else
    availability = LanguageAvailability()
    #endif
    return await availability.supportedLanguages.map { language in
        let id = language.minimalIdentifier
        let native = Locale(identifier: id).localizedString(forIdentifier: id) ?? ""
        return ["id": id, "name": Locale.current.localizedString(forIdentifier: id) ?? id, "native": native]
    }.sorted { ($0["name"] ?? "").localizedStandardCompare($1["name"] ?? "") == .orderedAscending }
}

// A suggestion only. The automatic translator still detects each message
// independently, so a group can switch languages in the middle of a chat.
private func detect(_ texts: [String]) -> [[String: String]] {
    let recognizer = NLLanguageRecognizer()
    let sample = texts.joined(separator: "\n")
    recognizer.processString(sample)
    guard sample.filter({ $0.isLetter }).count >= 4,
          let language = recognizer.dominantLanguage,
          let confidence = recognizer.languageHypotheses(withMaximum: 2)[language],
          confidence >= 0.6 else { return [] }
    return [["language": language.rawValue]]
}

// One session per detected source. An ambiguous message or a missing model must
// never prompt for a download in the middle of scrolling through a chat.
@available(macOS 26, *)
private func translate(_ texts: [String], from override: String, to target: Locale.Language) async -> [[String: String]] {
    var output = Array(repeating: ["status": "failed"], count: texts.count)
    var groups: [String: [Int]] = [:]
    for (index, text) in texts.enumerated() {
        let code: String
        if !override.isEmpty {
            code = override
        } else if let language = NLLanguageRecognizer.dominantLanguage(for: text) {
            code = language.rawValue
        } else {
            output[index] = ["status": "unclear"]
            continue
        }
        if Locale.Language(identifier: code).languageCode == target.languageCode {
            output[index] = ["status": "same"]
        } else {
            groups[code, default: []].append(index)
        }
    }
    for (code, indices) in groups {
        let source = Locale.Language(identifier: code)
        let session: TranslationSession
        #if compiler(>=6.3)
        if #available(macOS 26.4, *) {
            session = TranslationSession(installedSource: source, target: target, preferredStrategy: .highFidelity)
        } else {
            session = TranslationSession(installedSource: source, target: target)
        }
        #else
        session = TranslationSession(installedSource: source, target: target)
        #endif
        guard await session.isReady else {
            for index in indices { output[index] = ["status": "missing"] }
            continue
        }
        let requests = indices.map { TranslationSession.Request(sourceText: texts[$0]) }
        if let responses = try? await session.translations(from: requests) {
            for (index, response) in zip(indices, responses) {
                output[index] = ["status": "translated", "text": response.targetText]
            }
        }
    }
    return output
}
#endif

// The Rust worker owns the input during this call. No Swift pointer crosses an
// await. Only the worker waits on the semaphore, never the main thread.
private final class Reply: @unchecked Sendable {
    let ready = DispatchSemaphore(value: 0)
    var json: String?
}

@_cdecl("zapfast_translate")
public func runTranslation(_ input: UnsafePointer<CChar>) -> UnsafeMutablePointer<CChar>? {
    #if compiler(>=6.2) && canImport(Translation)
    if #available(macOS 26, *),
       let request = try? JSONDecoder().decode([String].self, from: Data(String(cString: input).utf8)) {
        let reply = Reply()
        Task.detached {
            defer { reply.ready.signal() }
            let rows: [[String: String]]
            switch request.first {
            case "languages":
                rows = await languages()
            case "detect":
                rows = detect(Array(request.dropFirst()))
            case "translate" where request.count >= 4:
                rows = await translate(Array(request.dropFirst(3)), from: request[1],
                                       to: Locale.Language(identifier: request[2]))
            default:
                return
            }
            if let data = try? JSONEncoder().encode(rows) {
                reply.json = String(decoding: data, as: UTF8.self)
            }
        }
        guard reply.ready.wait(timeout: .now() + 45) == .success, let json = reply.json else { return nil }
        return strdup(json)
    }
    #endif
    return nil
}

@_cdecl("zapfast_free_translation")
public func freeTranslation(_ value: UnsafeMutablePointer<CChar>) {
    free(value)
}
