#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct ID3DBlobVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *This, const void *riid, void **ppvObject);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *This);
    ULONG   (STDMETHODCALLTYPE *Release)(void *This);
    void*   (STDMETHODCALLTYPE *GetBufferPointer)(void *This);
    SIZE_T  (STDMETHODCALLTYPE *GetBufferSize)(void *This);
} ID3DBlobVtbl;

typedef struct ID3DBlob {
    ID3DBlobVtbl *lpVtbl;
} ID3DBlob;

typedef HRESULT (WINAPI *PFN_D3DCompileFromFile)(
    LPCWSTR pFileName,
    const void *pDefines,
    void *pInclude,
    LPCSTR pEntrypoint,
    LPCSTR pTarget,
    UINT Flags1,
    UINT Flags2,
    ID3DBlob **ppCode,
    ID3DBlob **ppErrorMsgs
);

int main(int argc, char **argv) {
    const char *target = NULL;
    const char *entry = NULL;
    const char *out_fh = NULL;
    const char *var_name = "g_shader";
    const char *input = NULL;

    for (int i = 1; i < argc; i++) {
        if (_stricmp(argv[i], "/T") == 0 && i + 1 < argc) target = argv[++i];
        else if (_stricmp(argv[i], "/E") == 0 && i + 1 < argc) entry = argv[++i];
        else if (_stricmp(argv[i], "/Fh") == 0 && i + 1 < argc) out_fh = argv[++i];
        else if (_stricmp(argv[i], "/Vn") == 0 && i + 1 < argc) var_name = argv[++i];
        else if (argv[i][0] != '/') input = argv[i];
    }

    if (!target || !entry || !out_fh || !input) {
        fprintf(stderr, "fxc-shim: missing required args\n");
        return 1;
    }

    HMODULE mod = LoadLibraryA("d3dcompiler_47.dll");
    if (!mod) {
        fprintf(stderr, "fxc-shim: failed to load d3dcompiler_47.dll\n");
        return 1;
    }
    PFN_D3DCompileFromFile fn = (PFN_D3DCompileFromFile)GetProcAddress(mod, "D3DCompileFromFile");
    if (!fn) {
        fprintf(stderr, "fxc-shim: D3DCompileFromFile not found\n");
        return 1;
    }

    int wlen = MultiByteToWideChar(CP_UTF8, 0, input, -1, NULL, 0);
    WCHAR *winput = (WCHAR *)malloc(wlen * sizeof(WCHAR));
    MultiByteToWideChar(CP_UTF8, 0, input, -1, winput, wlen);

    ID3DBlob *code = NULL;
    ID3DBlob *err = NULL;
    HRESULT hr = fn(winput, NULL, (void *)(uintptr_t)1, entry, target, (1u << 15), 0, &code, &err);
    free(winput);

    if (FAILED(hr) || !code) {
        if (err) {
            fprintf(stderr, "%.*s\n", (int)err->lpVtbl->GetBufferSize(err), (const char *)err->lpVtbl->GetBufferPointer(err));
            err->lpVtbl->Release(err);
        }
        fprintf(stderr, "fxc-shim: D3DCompileFromFile failed (0x%08lx)\n", (unsigned long)hr);
        return 1;
    }

    const unsigned char *bytes = (const unsigned char *)code->lpVtbl->GetBufferPointer(code);
    SIZE_T size = code->lpVtbl->GetBufferSize(code);

    FILE *fp = fopen(out_fh, "wb");
    if (!fp) {
        fprintf(stderr, "fxc-shim: failed to open output %s\n", out_fh);
        code->lpVtbl->Release(code);
        return 1;
    }

    fprintf(fp, "const BYTE %s[] =\n{\n", var_name);
    for (SIZE_T i = 0; i < size; i++) {
        fprintf(fp, "0x%02x%s", bytes[i], (i + 1 < size) ? "," : "");
        if ((i + 1) % 16 == 0) fprintf(fp, "\n");
    }
    fprintf(fp, "\n};\n");
    fclose(fp);
    code->lpVtbl->Release(code);
    if (err) err->lpVtbl->Release(err);
    return 0;
}
