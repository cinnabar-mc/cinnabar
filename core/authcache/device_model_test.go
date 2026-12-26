package authcache

import "testing"

// The expected values are models retail Windows clients sent at login.
func TestDesktopDeviceModelMatchesRetail(t *testing.T) {
	for _, c := range []struct{ product, manufacturer, form, want string }{
		{"MS-7C56", "Micro-Star International Co., Ltd.", "Unknown", "MS-7C56 Micro-Star International Co., Ltd. (Unknown)"},
		{"82XQ", "Lenovo", "Notebook", "82XQ Lenovo (Notebook)"},
		{"Nitro N50-610\n", "Acer\n", "Desktop", "Nitro N50-610 Acer (Desktop)"},
		{"To Be Filled By O.E.M.", "To Be Filled By O.E.M.", "", "To Be Filled By O.E.M. To Be Filled By O.E.M. (Unknown)"},
		{"", "Acer", "", "Acer (Unknown)"},
		{"", " ", "Desktop", ""},
	} {
		if got := desktopDeviceModel(c.product, c.manufacturer, c.form); got != c.want {
			t.Errorf("desktopDeviceModel(%q, %q, %q) = %q, want %q", c.product, c.manufacturer, c.form, got, c.want)
		}
	}
}

func TestAndroidDeviceModelMatchesRetail(t *testing.T) {
	for _, c := range []struct{ manufacturer, model, want string }{
		{"samsung\n", "SM-S928B\n", "SAMSUNG SM-S928B"},
		{"Xiaomi", "23028RNCAG", "XIAOMI 23028RNCAG"},
		{"samsung", "SM-G955x", "SAMSUNG SM-G955x"},
		{"HTC", "HTC One", "HTC ONE"},
		{"", "Pixel 9", "Pixel 9"},
		{"Google", "", ""},
	} {
		if got := androidDeviceModel(c.manufacturer, c.model); got != c.want {
			t.Errorf("androidDeviceModel(%q, %q) = %q, want %q", c.manufacturer, c.model, got, c.want)
		}
	}
}
