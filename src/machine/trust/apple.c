// Read the administrator trust record only. A certificate in a keychain
// without this record is not evidence of an approved system trust change.
#include <CoreFoundation/CoreFoundation.h>
#include <Security/Security.h>
#include <stdbool.h>
#include <stdint.h>

static bool tls_root(CFArrayRef settings) {
    if (!settings || CFArrayGetCount(settings) != 1) return false;
    CFDictionaryRef d = CFArrayGetValueAtIndex(settings, 0);
    if (!d || CFGetTypeID(d) != CFDictionaryGetTypeID()) return false;
    // Any additional usage, application, key use, allowed error or hostname
    // belongs to the administrator. Do not replace it, even for this CA.
    SecPolicyRef p = (SecPolicyRef)CFDictionaryGetValue(d, kSecTrustSettingsPolicy);
    CFNumberRef result = CFDictionaryGetValue(d, kSecTrustSettingsResult);
    // macOS can persist the server policy name alongside the policy object.
    // This is separate from a hostname constraint inside the SSL policy.
    CFTypeRef name = CFDictionaryGetValue(d, CFSTR("kSecTrustSettingsPolicyName"));
    if (name && !CFEqual(name, CFSTR("sslServer"))) return false;
    if (!p || CFGetTypeID(p) != SecPolicyGetTypeID() ||
        CFDictionaryGetCount(d) != 1 + (result != NULL) + (name != NULL)) return false;
    int32_t value;
    // A missing result in a constrained dictionary means TrustRoot.
    if (result && (CFGetTypeID(result) != CFNumberGetTypeID() ||
        !CFNumberGetValue(result, kCFNumberSInt32Type, &value) ||
        value != kSecTrustSettingsResultTrustRoot)) return false;
    CFDictionaryRef properties = SecPolicyCopyProperties(p);
    if (!properties) return false;
    CFTypeRef oid = CFDictionaryGetValue(properties, kSecPolicyOid);
    CFTypeRef client = CFDictionaryGetValue(properties, kSecPolicyClient);
    bool ok = oid && CFEqual(oid, kSecPolicyAppleSSL) &&
              (!client || CFEqual(client, kCFBooleanFalse)) &&
              !CFDictionaryContainsKey(properties, kSecPolicyName);
    CFRelease(properties);
    return ok;
}

// 0 missing, 1 SSL only, 2 foreign settings, negative OSStatus on error.
int32_t parcela_admin_tls(const uint8_t *der, size_t length) {
    if (!der || length == 0 || length > 65536) return errSecParam;
    CFDataRef data = CFDataCreate(NULL, der, (CFIndex)length);
    if (!data) return errSecAllocate;
    SecCertificateRef cert = SecCertificateCreateWithData(NULL, data);
    CFRelease(data);
    if (!cert) return errSecDecode;
    CFArrayRef settings = NULL;
    OSStatus status = SecTrustSettingsCopyTrustSettings(cert, kSecTrustSettingsDomainAdmin, &settings);
    CFRelease(cert);
    if (status == errSecItemNotFound || status == errSecNoTrustSettings) return 0;
    if (status != errSecSuccess) return status < 0 ? status : errSecInternalComponent;
    int32_t kind = tls_root(settings) ? 1 : 2;
    if (settings) CFRelease(settings);
    return kind;
}
