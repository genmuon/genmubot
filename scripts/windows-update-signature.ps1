# Decode only the leaf certificate's Subject Name. Display-name APIs can fall back to other attributes.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class GenmubotUpdateSigner
{
    [StructLayout(LayoutKind.Sequential)]
    private struct Blob
    {
        public int Length;
        public IntPtr Data;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct NameAttribute
    {
        public IntPtr Oid;
        public uint ValueType;
        public Blob Value;
    }

    [DllImport("crypt32.dll", ExactSpelling = true)]
    private static extern bool CryptDecodeObjectEx(
        uint encoding, IntPtr structure, byte[] encoded, int length, uint flags,
        IntPtr parameters, out IntPtr decoded, out int decodedLength);

    [DllImport("crypt32.dll", ExactSpelling = true, CharSet = CharSet.Ansi)]
    private static extern IntPtr CertFindRDNAttr(string oid, IntPtr decodedName);

    [DllImport("kernel32.dll", ExactSpelling = true)]
    private static extern IntPtr LocalFree(IntPtr memory);

    public static string CommonName(byte[] subject)
    {
        const uint x509AsnEncoding = 1;
        const int x509UnicodeName = 20;
        const uint decodeAlloc = 0x8000;
        IntPtr name;
        int length;
        if (!CryptDecodeObjectEx(x509AsnEncoding, new IntPtr(x509UnicodeName), subject,
                subject.Length, decodeAlloc, IntPtr.Zero, out name, out length))
            throw new InvalidOperationException("Invalid Windows signer subject");
        try
        {
            IntPtr commonName = CertFindRDNAttr("2.5.4.3", name);
            if (commonName == IntPtr.Zero)
                throw new InvalidOperationException("Windows signer subject has no common name");
            var attribute = (NameAttribute)Marshal.PtrToStructure(commonName, typeof(NameAttribute));
            // X509_UNICODE_NAME returns UTF-16 except for values that are not strings.
            if (attribute.ValueType < 3 || attribute.Value.Length <= 0 ||
                attribute.Value.Length % 2 != 0 || attribute.Value.Data == IntPtr.Zero)
                throw new InvalidOperationException("Invalid Windows signer common name");
            return Marshal.PtrToStringUni(attribute.Value.Data, attribute.Value.Length / 2);
        }
        finally
        {
            LocalFree(name);
        }
    }
}
'@

function Write-UpdateSignerIdentity {
    $signature = Microsoft.PowerShell.Security\Get-AuthenticodeSignature -LiteralPath $env:GENMUBOT_UPDATE_FILE
    if ($signature.Status -ne 'Valid' -or $signature.SignatureType -ne 'Authenticode' -or !$signature.SignerCertificate) {
        exit 1
    }
    $name = [GenmubotUpdateSigner]::CommonName($signature.SignerCertificate.SubjectName.RawData)
    [Console]::WriteLine([BitConverter]::ToString([Text.Encoding]::UTF8.GetBytes($name)).Replace('-', ''))
}
