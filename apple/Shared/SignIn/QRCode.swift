import CoreGraphics
import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import ImageIO

/// Making and reading QR codes with Core Image.
nonisolated enum QRCode {
    /// One pixel per module: drawn with interpolation off, it stays crisp at any size.
    static func image(for text: String) -> CGImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        filter.correctionLevel = "M"
        guard let output = filter.outputImage else { return nil }
        return CIContext().createCGImage(output, from: output.extent)
    }

    /// The texts of the codes in a picture.
    static func messages(in image: CGImage) -> [String] {
        let detector = CIDetector(ofType: CIDetectorTypeQRCode, context: nil, options: [CIDetectorAccuracy: CIDetectorAccuracyHigh])
        let features = detector?.features(in: CIImage(cgImage: image)) ?? []
        return features.compactMap { ($0 as? CIQRCodeFeature)?.messageString }
    }

    /// The codes in an image file's data (a photo, a screenshot, a dropped PNG).
    static func messages(inImageData data: Data) -> [String] {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let image = CGImageSourceCreateImageAtIndex(source, 0, nil) else { return [] }
        return messages(in: image)
    }

    /// The first onboarding link in an image's codes, read off the main thread.
    @concurrent
    static func onboardingLink(inImageData data: Data) async -> String? {
        messages(inImageData: data).lazy.compactMap { OnboardingRoute.parse($0)?.raw }.first
    }
}
